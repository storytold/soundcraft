//! Track menu commands.
use super::more_util::{activate_playlist, drop_settings_without_a_track, midi_settings_of_copy, new_playlist_name};
use super::{
    CommandSpec, always, bad, bool_or, comments_param, has_selection, has_tracks, i64_or, range_param, str_param, track_param, tracks_param,
    tracks_required, validate_automation_target,
};

use crate::no_input::NewTrackInputs;
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::follow::part;
use soundcraft_model::{
    AutoParam, AutomationLane, ChannelFormat, ClipContent, ClipId, Group, GroupId, Playlist, Route, Session, Track, TrackHeight, TrackId, TrackKind,
};

/// The instrument a new instrument track gets when none is named.
pub(crate) const DEFAULT_INSTRUMENT: &str = "subtractive_synth";

/// Returns the track command specifications exposed to UI and automation clients.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "track.new",
            "New...",
            ["Track"],
            Some("Cmd+Shift+N"),
            "{count?: 1, format?: mono|stereo|5.1…, kind?: audio|aux|master|midi|instrument|vca|folder (sums its members through a bus)|basic_folder (only groups them), name?, timebase?: samples|ticks, instrument?: plugin id, rows?: [objects with the same fields] (1–128 tracks total)}",
            always,
            new_track
        ),
        cmd!(
            "track.group",
            "Group...",
            ["Track"],
            Some("Cmd+G"),
            "{name?, tracks?, edit?: true, mix?: true, attributes?: [volume|mute|pan|insert_<a..j>_controls|insert_<a..j>_bypass|send_<a..j>_level|send_<a..j>_mute|send_<a..j>_pan|record|input_monitor|solo|automation_mode], default volume, mute, solo, record}",
            has_selection,
            group
        ),
        cmd!("track.ungroup", "Delete Group", [], None, "{group: id|name}", always, delete_group),
        cmd!("track.groups_delete_active", "Delete Active Groups", [], None, "{} — inactive groups stay", has_active_groups, delete_active_groups),
        cmd!(
            "track.group_toggle",
            "Toggle Group Active",
            [],
            None,
            "{group: id|name, resume?: false} (`resume`: when this turns the group off while all groups are suspended, resuming them brings it back)",
            always,
            toggle_group
        ),
        cmd!(
            "track.group_modify",
            "Modify Group",
            [],
            None,
            "{group: id|name, name?, tracks?, edit?, mix?, color?: [r,g,b], attributes?: [names] (replaces the linked controls)}",
            always,
            modify_group
        ),
        cmd!(
            noundo "track.group_attributes_save_preset",
            "Save Group Attribute Preset",
            [],
            None,
            "{path, name?, attributes?: [names] | group?: id|name, replace?} — writes the attributes (or the group's) as a preset file; a file holding another preset is kept unless replace is true",
            always,
            save_attribute_preset
        ),
        cmd!(
            query "track.group_attributes_load_preset",
            "Load Group Attribute Preset",
            [],
            None,
            "{path} — reads a preset file and replies with its name and attributes; apply them with track.group or track.group_modify",
            always,
            load_attribute_preset
        ),
        cmd!(
            "track.group_duplicate",
            "Duplicate Group",
            [],
            None,
            "{group: id|name, name?, tracks?, edit?, mix?, attributes?: [names]} — a new group with the same tracks and settings (or those given) and the next free letter",
            has_free_group_letter,
            duplicate_group
        ),
        cmd!(
            "track.restore_shown",
            "Restore Previously Shown Tracks",
            [],
            None,
            "{} — hides and shows the tracks as they were before the first Hide or Show Only Tracks in Group since the last restore or Show All Tracks",
            has_shown_before,
            restore_shown_tracks
        ),
        cmd!("track.group_hide", "Hide Tracks in Group", [], None, "{group: id|name, hidden?: true}", has_groups, hide_group_tracks),
        cmd!(
            "track.group_show_only",
            "Show Only Tracks in Group",
            [],
            None,
            "{group: id|name} — shows the group's tracks, opening the folders that hold them, and hides every other track",
            has_groups,
            show_only_group
        ),
        cmd!(
            "track.reveal",
            "Reveal Track",
            [],
            None,
            "{track} — un-hides the track and un-hides and opens the folders it is in",
            has_tracks,
            reveal_track
        ),
        cmd!("track.show_all", "Show All Tracks", [], None, "{} — shows every hidden track", always, show_all_tracks),
        cmd!(
            "track.duplicate",
            "Duplicate...",
            ["Track"],
            Some("Alt+Shift+D"),
            "{tracks?, playlists?: true, automation?: true, inserts?: true, sends?: true, groups?: false (join the source tracks' Edit/Mix groups)}",
            has_selection,
            duplicate
        ),
        cmd!(
            "track.split_into_mono",
            "Split into Mono",
            ["Track"],
            None,
            "{tracks?} — new mono tracks with the level, pan, mute, solo, VCA, output, sends, folder and automation of the track they come from, so the mix stays the same once the original is made inactive (it stays as it is and keeps sounding and feeding its output and sends, so until then the new tracks add to it; a side that isn't panned hard left or right gets quieter by the pan law, which stereo panners don't have); plug-ins, and the sends of a track wider than stereo, stay on the original → {tracks, plugins_left_out: how many plug-ins the new tracks do without}",
            has_selection,
            split_mono
        ),
        cmd!(
            "track.merge_to_stereo",
            "Merge into Stereo",
            ["Track"],
            None,
            "{tracks?: [two mono audio tracks]} — makes a stereo track below them with their clips rendered at the same times (clip gain, fades and mutes as heard). Mixer settings, sends and automation the two share are kept, and each side keeps its pan (hard left and right if both are centered); `started_fresh` lists what differed or can't be kept, and `plugins_left_out` counts the plug-ins, which stay on the mono tracks. The upper track is the left side, unless the names end in L and R. The mono tracks stay as they are",
            has_mono_pair,
            merge_to_stereo
        ),
        cmd!("track.make_inactive", "Make Inactive", ["Track"], None, "{tracks?, inactive?: bool}", has_selection, |e, p| flag(
            e,
            p,
            "track.make_inactive",
            |t, v| t.inactive = v,
            |t| t.inactive
        )),
        cmd!(
            "track.move_to_new_folder",
            "Move to New Folder...",
            ["Track"],
            Some("Cmd+Alt+Shift+N"),
            "{tracks?, name?}",
            has_selection,
            move_to_folder
        ),
        cmd!("track.move_to_folder", "Move to Folder", [], None, "{tracks?, folder}", has_selection, move_into_folder),
        cmd!("track.remove_from_folder", "Remove from Folder", [], None, "{tracks?}", has_selection, remove_from_folder),
        cmd!(
            "track.change_width",
            "Change Track Width",
            ["Track", "Change Track Width"],
            None,
            "{tracks?, format: mono|stereo|…} — between mono and stereo the pan and its automation stay in place",
            has_selection,
            change_width
        ),
        cmd!("track.delete", "Delete", ["Track"], None, "{tracks?}", has_selection, delete),
        cmd!("track.rename", "Rename Track", [], None, "{track, name}", has_tracks, rename),
        cmd!("track.comments", "Track Comments", [], None, "{track, comments: at most 4096 characters}", has_tracks, comments),
        cmd!(
            "track.color",
            "Track Color",
            [],
            None,
            "{tracks?, color: [r,g,b] | automatic track colour 0..15 (wraps) | \"default\"} or {tracks?, swatch: Color Palette swatch 0..68, row by row}; replies {color: [r,g,b]}, or for \"default\" {colors: [[r,g,b], ...]}, one per track",
            has_selection,
            color
        ),
        cmd!(
            "track.height",
            "Track Height",
            [],
            None,
            "{tracks?, height: micro|mini|small|medium|large|jumbo|extreme | points, fit?: bool}",
            has_selection,
            height
        ),
        cmd!("track.height_up", "Increase Track Height", [], Some("Ctrl+Up"), "{tracks?} — one preset taller", has_selection, |e, p| height_step(
            e, p, true
        )),
        cmd!("track.height_down", "Decrease Track Height", [], Some("Ctrl+Down"), "{tracks?} — one preset shorter", has_selection, |e, p| {
            height_step(e, p, false)
        }),
        cmd!("track.view", "Track View", [], None, "{tracks?, view: waveform|blocks|notes|volume|pan|mute|<automation id>}", has_selection, view),
        cmd!("track.hide", "Hide Track", [], None, "{tracks?, hidden?: bool}", has_selection, |e, p| flag(
            e,
            p,
            "track.hide",
            |t, v| t.hidden = v,
            |t| t.hidden
        )),
        cmd!("track.pin", "Pin Track", [], None, "{tracks?}", has_selection, |e, p| flag(e, p, "track.pin", |t, v| t.pinned = v, |t| t.pinned)),
        cmd!(
            "track.move",
            "Move Track",
            [],
            None,
            "{track | tracks, to: index in the list without the moved blocks, folder?: folder track or null for the top level} — moves the tracks with their folder members, together and in their order; they join the folder of the track they land before unless `folder` says",
            has_tracks,
            move_track
        ),
        cmd!(
            "track.freeze",
            "Freeze",
            ["Track"],
            None,
            "{tracks?, value?: bool} (toggles when omitted) — plays the tracks from a render of their clips and plugins; editing those unfreezes them",
            has_selection,
            crate::freeze::command
        ),
        cmd!(
            "track.commit",
            "Commit...",
            ["Track"],
            Some("Alt+Shift+C"),
            "{tracks?} → tracks; a warning, failed_plugins, late_tracks, missing_plugins and left_out as file.bounce_mix gives them",
            has_selection,
            commit
        ),
        cmd!("track.bypass_inserts", "All", ["Track", "Bypass Inserts"], Some("Shift+A"), "{tracks?, bypass?: bool}", has_selection, bypass_inserts),
        cmd!(
            "track.mute_sends",
            "All",
            ["Track", "Mute Sends"],
            Some("Shift+Q"),
            "{tracks?, mute?: bool} (toggles when omitted)",
            has_selection,
            |e, p| super::track_more::mute_sends_where(e, p, 0, 10)
        ),
        cmd!(noundo "track.set_record_to_input_only", "Set Record Tracks to Input Only", ["Track"], None, "{}", always, |e, _| {
            Ok(json!({"tracks": set_record_input(e, true)}))
        }),
        cmd!(noundo "track.set_record_to_auto_input", "Set Record Tracks to Auto Input", ["Track"], None, "{}", always, |e, _| {
            Ok(json!({"tracks": set_record_input(e, false)}))
        }),
        cmd!(
            noundo "track.toggle_record_input_mode",
            "Toggle Record Tracks Between Auto Input and Input Only",
            [],
            Some("Alt+K"),
            "{} — Input Only when any record-enabled track is on Auto Input, else Auto Input",
            always,
            |e, _| {
                let auto = e.session().tracks.iter().any(|t| t.mixer.record_arm && !t.mixer.input_monitor);
                let n = set_record_input(e, auto);
                Ok(json!({"tracks": n, "input_only": auto}))
            }
        ),
        cmd!(noundo "track.scroll_to", "Scroll to Track...", ["Track"], Some("Cmd+Alt+F"), "{track}", has_tracks, |e, p| {
            let t = track_param(e, "track.scroll_to", p, "track")?.ok_or_else(|| bad("track.scroll_to", "`track` required"))?;
            // A track no window can show is refused before the selection changes: the command has no undo step to restore it.
            if !super::track_paths::can_be_shown(e.session(), t) {
                return Err(bad("track.scroll_to", "the track is in folders nested too deeply to show"));
            }
            let s = e.session_mut();
            s.edit.selected_tracks = vec![t];
            Ok(json!({"track": t}))
        }),
        cmd!("track.clear_clip_indicators", "Clear All Clip Indicators", ["Track"], Some("Alt+C"), "{}", always, |_, _| Ok(json!({"cleared": true}))),
        cmd!("track.clear_trim_automation", "Clear Trim Automation", ["Track"], None, "{tracks?}", has_selection, super::track_more::clear_trim),
        cmd!("track.create_click", "Create Click Track", ["Track"], None, "{}", always, create_click),
        cmd!("track.playlist_new", "New Playlist", [], None, "{track?, name?}", has_selection, |e, p| new_playlist(e, p, false)),
        cmd!("track.playlist_duplicate", "Duplicate Playlist", [], None, "{track?, name?}", has_selection, |e, p| new_playlist(e, p, true)),
        cmd!("track.playlist_select", "Select Playlist", [], None, "{track?, index | name}", has_selection, select_playlist),
        cmd!(
            "track.playlist_delete_unused",
            "Delete Unused Playlists",
            [],
            None,
            "{tracks? | playlists?: [{track, index, name?}]} — every unused playlist of the tracks, or the ones listed, on any tracks; refused, with nothing deleted, when one listed is in use, missing, or not called `name` → {deleted}",
            has_tracks,
            delete_unused_playlists
        ),
        cmd!(noundo "track.folder_toggle", "Open/Close Folder", [], None, "{track, open?: bool}", has_tracks, |e, p| {
            let t = track_param(e, "track.folder_toggle", p, "track")?.ok_or_else(|| bad("track.folder_toggle", "`track` required"))?;
            let v = p.get("open").and_then(Value::as_bool);
            let s = e.session_mut();
            let tr = s.track_mut(t).ok_or_else(|| bad("track.folder_toggle", "no track"))?;
            tr.folder_open = v.unwrap_or(!tr.folder_open);
            Ok(json!({"open": tr.folder_open}))
        }),
        cmd!("track.vca", "Assign to VCA", [], None, "{tracks?, vca: VCA track id|name | null}", has_selection, |e, p| {
            let tracks = tracks_required(e, "track.vca", p)?;
            let vca = match p.get("vca") {
                Some(Value::Null) => None,
                _ => track_param(e, "track.vca", p, "vca")?,
            };
            if let Some(v) = vca
                && e.session().track(v).is_none_or(|t| t.kind != TrackKind::Vca)
            {
                return Err(bad("track.vca", "`vca` must be a VCA Master track"));
            }
            let s = e.session_mut();
            for t in &tracks {
                if let Some(tr) = s.track_mut(*t) {
                    tr.mixer.vca = vca.map(|v| v.0);
                }
            }
            Ok(json!({"vca": vca}))
        }),
        cmd!(
            "track.playlist_promote",
            "Promote to Main Playlist",
            [],
            None,
            "{track, playlist: index, start?, end?} (copy that range from an alternate playlist into the active one; gaps between its clips clear the active one)",
            has_tracks,
            |e, p| {
                let t = track_param(e, "track.playlist_promote", p, "track")?.ok_or_else(|| bad("track.playlist_promote", "`track` required"))?;
                let idx =
                    p.get("playlist").and_then(Value::as_u64).ok_or_else(|| bad("track.playlist_promote", "`playlist` index required"))? as usize;
                let r = range_param(e, "track.playlist_promote", p)?;
                if r.is_empty() {
                    return Err(bad("track.playlist_promote", "give `start` and `end`"));
                }
                let (has_clips, active) = {
                    let tr = e.session().track(t).ok_or_else(|| bad("track.playlist_promote", "no track"))?;
                    let src = tr.playlists.get(idx).ok_or_else(|| bad("track.playlist_promote", "no such playlist"))?;
                    (src.clips.iter().any(|c| c.range().overlaps(&r)), tr.active_playlist)
                };
                if idx == active {
                    return Err(bad("track.playlist_promote", "that playlist is already active"));
                }
                // Empty space on its own copies nothing and changes nothing.
                if !has_clips {
                    return Ok(json!({"clips": []}));
                }
                let s = e.session_mut();
                // Copy the clips of the source playlist inside the range (via a temporary active switch).
                if let Some(tr) = s.track_mut(t) {
                    tr.active_playlist = idx;
                }
                let clips = crate::edit::copy_range(s, t, r);
                let performances = crate::edit::copied_performances(s, t, r, &clips);
                if let Some(tr) = s.track_mut(t) {
                    tr.active_playlist = active;
                }
                // From the first clip copied to the last, the main playlist takes what the source holds,
                // its gaps included. The empty edges of the range, before the first clip and after the
                // last, leave the main playlist's material where it is.
                let first = clips.iter().map(|c| c.start).min().unwrap_or(0);
                let last = clips.iter().map(|c| c.end()).max().unwrap_or(0);
                let part = soundcraft_time::Range::new(r.start + first, r.start + last);
                // Neither playlist's held notes ring into the other's material.
                crate::edit::end_held_notes(s, t, part.start, true);
                let ids = crate::edit::paste(s, t, r.start, &clips, r.len(), false).unwrap_or_default();
                crate::clip_effects::share_copy(s, clips.iter().zip(ids.iter().copied()), r.start);
                crate::edit::keep_performances(s, &ids, performances);
                crate::edit::end_held_notes(s, t, part.end, true);
                Ok(json!({"clips": ids}))
            }
        ),
        cmd!(
            "track.input",
            "Track Input",
            [],
            None,
            "{tracks?, input: none|existing bus name|In N[-M] (N >= 1, M >= N)|inst:<track>:<output> (an output of an instrument: 0 is its main one)|MIDI:<channel 1-16 or *>:<device or *> (MIDI and instrument tracks), hardware?: true takes a hardware name even if a bus has it, cascade?: bool (`In N`, N up to 1024, on the first track, the channels after it on the next; the reply's `tracks` lists each {track, input}), create_bus?: bool (default false)}",
            has_selection,
            |e, p| route(e, p, true)
        ),
        cmd!(
            "track.output",
            "Track Output",
            [],
            None,
            "{tracks?, output: main|none|existing bus name|output path name, create_bus?: bool (default false)}",
            has_selection,
            |e, p| route(e, p, false)
        ),
        cmd!(
            "track.midi_output",
            "Track MIDI Output",
            [],
            None,
            "{tracks?, output: MIDI:<channel 1-16>:<device>|none} — MIDI and instrument tracks; a device that is unavailable (not listed) stays chosen",
            has_selection,
            midi_output
        ),
        cmd!("track.timebase", "Track Timebase", [], None, "{tracks?, ticks: bool}", has_selection, |e, p| flag(
            e,
            p,
            "track.timebase",
            |t, v| t.ticks_timebase = v,
            |t| t.ticks_timebase
        )),
        cmd!(
            "track.elastic",
            "Elastic Audio",
            [],
            None,
            "{tracks?, algorithm?: polyphonic|rhythmic|monophonic|varispeed|x-form|none}",
            has_selection,
            |e, p| {
                let tracks = tracks_required(e, "track.elastic", p)?;
                let alg = str_param(p, "algorithm").filter(|a| *a != "none").map(str::to_string);
                let s = e.session_mut();
                for t in tracks {
                    if let Some(tr) = s.track_mut(t) {
                        tr.elastic = alg.clone();
                    }
                }
                Ok(json!({"algorithm": alg}))
            }
        ),
        cmd!(
            "track.group_suspend_all",
            "Suspend All Groups",
            [],
            Some("Cmd+Shift+G"),
            "{suspend?: bool} (toggles when omitted; resuming brings back exactly the groups the suspension turned off)",
            always,
            suspend_all_groups
        ),
    ]
}

/// Creates either one legacy row or several validated rows as one command.
fn new_track(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut inputs = NewTrackInputs::default();
    let ids = if let Some(rows) = p.get("rows") {
        let rows = rows.as_array().ok_or_else(|| bad("track.new", "`rows` must be an array"))?;
        if rows.is_empty() || rows.len() > 128 {
            return Err(bad("track.new", "`rows` must contain 1–128 rows"));
        }
        let mut total = 0_i64;
        for row in rows {
            if !row.is_object() || row.get("rows").is_some() {
                return Err(bad("track.new", "each row must be an object without nested rows"));
            }
            total = total.saturating_add(i64_or(row, "count", 1).clamp(1, 128));
        }
        if total > 128 {
            return Err(bad("track.new", "a single creation is limited to 128 tracks"));
        }
        let mut ids = Vec::new();
        for row in rows {
            ids.extend(new_track_row(e, row, &mut inputs)?);
        }
        ids
    } else {
        new_track_row(e, p, &mut inputs)?
    };
    place_after_selection(e.session_mut(), &ids);
    e.session_mut().edit.selected_tracks = ids.clone();
    Ok(json!({"tracks": ids}))
}

/// All rows run inside one command, so failures roll back and Undo covers the whole creation.
pub(super) fn new_track_row(e: &mut Engine, p: &Value, inputs: &mut NewTrackInputs) -> Result<Vec<TrackId>> {
    let count = i64_or(p, "count", 1).clamp(1, 128) as usize;
    let kind = match str_param(p, "kind") {
        Some(k) => TrackKind::from_id(k).ok_or_else(|| bad("track.new", format!("unknown kind `{k}`")))?,
        None => TrackKind::Audio,
    };
    let default_fmt = if matches!(kind, TrackKind::Master | TrackKind::Aux | TrackKind::Instrument) || kind.is_folder() {
        ChannelFormat::Stereo
    } else {
        ChannelFormat::Mono
    };
    let format = match str_param(p, "format") {
        Some(f) => ChannelFormat::from_id(f).ok_or_else(|| bad("track.new", format!("unknown format `{f}`")))?,
        None => default_fmt,
    };
    let name = str_param(p, "name").map(str::to_string);
    let ticks = str_param(p, "timebase").map(|t| t == "ticks");
    // A missing instrument asks for the default; an explicit value must be a string plugin id,
    // even before a non-instrument row ignores it, so a number is not silently treated as absent.
    let instrument = match p.get("instrument") {
        None => None,
        Some(value) => {
            let id = value.as_str().ok_or_else(|| bad("track.new", "`instrument` must be a plugin id string"))?;
            if kind == TrackKind::Instrument {
                let info = super::clap::plugin_info(id).ok_or_else(|| super::clap::unknown_plugin("track.new", id))?;
                if !info.is_instrument {
                    return Err(bad("track.new", format!("`{id}` is not an instrument")));
                }
                Some(info.id.to_string())
            } else {
                None
            }
        }
    };
    let device_inputs = e.device_inputs;
    let s = e.session_mut();
    let mut inputs = (kind == TrackKind::Audio).then(|| inputs.for_row(s, format, count, device_inputs)).into_iter().flatten();
    let mut ids = Vec::new();
    for _ in 0..count {
        let id = s.add_track(kind, format, name.as_deref());
        if let Some(t) = s.track_mut(id) {
            if let Some(input) = inputs.next()
                && t.mixer.input == Route::None
            {
                t.mixer.input = input;
            }
            if let Some(tb) = ticks {
                t.ticks_timebase = tb;
            }
            if kind == TrackKind::Instrument {
                t.instrument = Some(soundcraft_model::Insert::new(instrument.clone().unwrap_or_else(|| DEFAULT_INSTRUMENT.into())));
            }
            // A new Aux is usually an effect return or a submix: a solo elsewhere keeps it audible.
            t.mixer.solo_safe = kind == TrackKind::Aux;
        }
        if kind == TrackKind::Folder {
            let folder_name = s.track(id).map(|track| track.name.clone()).unwrap_or_else(|| "Folder".into());
            let bus_name = unique_folder_bus_name(s, &format!("{folder_name} Bus"), None);
            let bus = s.add_bus(&bus_name, format);
            if let Some(track) = s.track_mut(id) {
                track.mixer.input = Route::Bus(bus);
            }
        }
        ids.push(id);
    }
    e.new_plugin_instances(&ids);
    Ok(ids)
}

fn group(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.group", p)?;
    let attributes = super::mix::attributes_param(p, "track.group")?
        .unwrap_or_else(|| super::mix::DEFAULT_GROUP_ATTRIBUTES.iter().map(|a| a.to_string()).collect());
    let s = e.session_mut();
    let id = GroupId(s.alloc());
    let letter = free_group_letter(s).unwrap_or('z');
    let name = str_param(p, "name").map_or_else(|| format!("Group {}", s.groups.len() + 1), str::to_string);
    let color = s.next_track_color();
    s.groups.push(Group {
        id,
        name,
        letter,
        members: tracks,
        edit: bool_or(p, "edit", true),
        mix: bool_or(p, "mix", true),
        active: true,
        color,
        attributes: attributes.clone(),
        use_defaults: false,
    });
    Ok(json!({"group": id, "attributes": attributes}))
}

fn find_group(e: &Engine, p: &Value, cmd: &str) -> Result<GroupId> {
    let s = e.session();
    let g = match (p.get("group").and_then(Value::as_u64), str_param(p, "group")) {
        (Some(n), _) => s.groups.iter().find(|g| g.id.0 == n),
        (_, Some(name)) => s.groups.iter().find(|g| g.name == name || g.letter.to_string() == name),
        _ => None,
    };
    g.map(|g| g.id).ok_or_else(|| bad(cmd, "unknown `group`"))
}

fn delete_group(e: &mut Engine, p: &Value) -> Result<Value> {
    let g = find_group(e, p, "track.ungroup")?;
    e.session_mut().groups.retain(|x| x.id != g);
    Ok(json!({}))
}

fn has_active_groups(e: &Engine) -> std::result::Result<(), String> {
    if e.session().groups.iter().any(|g| g.active) { Ok(()) } else { Err("no group is active".into()) }
}

fn delete_active_groups(e: &mut Engine, _: &Value) -> Result<Value> {
    has_active_groups(e).map_err(|why| bad("track.groups_delete_active", why))?;
    let s = e.session_mut();
    let before = s.groups.len();
    s.groups.retain(|g| !g.active);
    Ok(json!({"deleted": before - s.groups.len()}))
}

fn toggle_group(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.group_toggle";
    let g = find_group(e, p, CMD)?;
    let resume = match p.get("resume") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "`resume` must be a bool"))?,
    };
    let s = e.session_mut();
    let mut active = false;
    if let Some(gr) = s.groups.iter_mut().find(|x| x.id == g) {
        gr.active = !gr.active;
        active = gr.active;
    }
    // Chosen by hand during a suspension: resuming leaves the group as it is now, unless it is asked to bring it back.
    let back = resume && !active && groups_suspended(s);
    s.edit.set_flag(&suspended_flag(g), back);
    Ok(json!({"active": active}))
}

/// The edit flag set while every group is suspended; `{GROUPS_SUSPENDED}.<group id>` marks each group the
/// suspension turned off, so resuming brings back exactly those.
pub(crate) const GROUPS_SUSPENDED: &str = "groups_suspended";

/// The edit flag marking `group` as turned off by the suspension (see [`GROUPS_SUSPENDED`]).
pub(super) fn suspended_flag(group: soundcraft_model::GroupId) -> String {
    format!("{GROUPS_SUSPENDED}.{}", group.0)
}

/// Whether Suspend All Groups is on. A group turned on since then is active all the same.
pub fn groups_suspended(s: &Session) -> bool {
    s.edit.flag(GROUPS_SUSPENDED)
}

impl Engine {
    /// Whether resuming the suspended groups turns `group` on.
    pub fn group_resumes(&self, group: soundcraft_model::GroupId) -> bool {
        self.session().edit.flag(&suspended_flag(group))
    }
}

/// Suspend All Groups (#1991), as in Pro Tools: every group goes inactive at once, and the next press
/// brings back exactly the groups that were active. The suspension and the groups it turned off are
/// kept in the session's edit flags, so they are saved with the session and undone with the edit.
fn suspend_all_groups(e: &mut Engine, p: &Value) -> Result<Value> {
    const SUSPENDED: &str = GROUPS_SUSPENDED;
    let suspended = groups_suspended(e.session());
    let suspend = match p.get("suspend") {
        None => !suspended,
        Some(v) => v.as_bool().ok_or_else(|| bad("track.group_suspend_all", "`suspend` must be a bool"))?,
    };
    // Already in that state: leave the session untouched, so no undo step is recorded.
    if suspend == suspended {
        return Ok(json!({"suspended": suspend}));
    }
    let s = e.session_mut();
    if suspend {
        for g in s.groups.iter_mut().filter(|g| g.active) {
            s.edit.set_flag(&suspended_flag(g.id), true);
            g.active = false;
        }
        s.edit.set_flag(SUSPENDED, true);
    } else {
        for g in &mut s.groups {
            g.active |= s.edit.flag(&suspended_flag(g.id));
        }
        s.edit.flags.retain(|f| f != SUSPENDED && !f.starts_with(&format!("{SUSPENDED}.")));
    }
    Ok(json!({"suspended": suspend}))
}

/// Change an existing group's name, membership and Edit/Mix linking. Omitted fields keep their value.
fn modify_group(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.group_modify";
    let g = find_group(e, p, CMD)?;
    let attributes = super::mix::attributes_param(p, CMD)?;
    // Absent `tracks` leaves membership alone; present, it replaces it. Only an array counts, so a
    // mistyped param can't silently swap the members for whatever happens to be selected.
    let members = match p.get("tracks") {
        None => None,
        Some(Value::Array(_)) => {
            let mut t = tracks_param(e, CMD, p)?;
            // A track listed twice would take every linked move twice over.
            let mut seen = std::collections::HashSet::new();
            t.retain(|id| seen.insert(*id));
            if t.is_empty() {
                return Err(bad(CMD, "a group needs at least one track"));
            }
            Some(t)
        }
        Some(_) => return Err(bad(CMD, "`tracks` must be an array of track ids or names")),
    };
    let name = match str_param(p, "name") {
        None => None,
        Some(n) => {
            let n = n.trim();
            if n.is_empty() {
                return Err(bad(CMD, "`name` must not be empty"));
            }
            // `find_group` resolves by name, so duplicates would make a group unaddressable.
            if e.session().groups.iter().any(|x| x.name == n && x.id != g) {
                return Err(bad(CMD, format!("a group named `{n}` already exists")));
            }
            let mut n = n.to_string();
            soundcraft_model::truncate_chars(&mut n, soundcraft_model::MAX_NAME_CHARS);
            Some(n)
        }
    };
    let color = match p.get("color") {
        None => None,
        Some(Value::Array(a)) if a.len() == 3 => {
            let ch: Vec<u8> = a.iter().filter_map(Value::as_u64).filter_map(|v| u8::try_from(v).ok()).collect();
            match ch[..] {
                [r, g, b] => Some([r, g, b]),
                _ => return Err(bad(CMD, "`color` components must be integers 0..=255")),
            }
        }
        Some(_) => return Err(bad(CMD, "`color` must be [r,g,b]")),
    };
    let s = e.session_mut();
    let Some(gr) = s.groups.iter_mut().find(|x| x.id == g) else { return Err(bad(CMD, "unknown `group`")) };
    if let Some(n) = name {
        gr.name = n;
    }
    if let Some(c) = color {
        gr.color = c;
    }
    if let Some(m) = members {
        gr.members = m;
    }
    gr.edit = bool_or(p, "edit", gr.edit);
    gr.mix = bool_or(p, "mix", gr.mix);
    // Omitted, a group keeps its saved attributes, also any this build does not know.
    if let Some(a) = attributes {
        set_group_attributes(gr, a);
    }
    Ok(json!({"group": g, "name": gr.name, "tracks": gr.members, "edit": gr.edit, "mix": gr.mix, "color": gr.color, "attributes": gr.attributes}))
}

/// Link the controls `attributes` names. A group that followed the session's default attributes stops
/// following them once it links others, or saving would put the defaults back.
fn set_group_attributes(group: &mut Group, attributes: Vec<String>) {
    if group.attributes != attributes {
        group.attributes = attributes;
        group.use_defaults = false;
    }
}

/// The `format` of a group attribute preset file.
const ATTRIBUTE_PRESET_FORMAT: &str = "soundcraft-group-attributes";
/// The preset file version this build writes and reads.
const ATTRIBUTE_PRESET_VERSION: u64 = 1;

/// Save a group attribute preset: the `attributes` given, or the `group`'s.
fn save_attribute_preset(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.group_attributes_save_preset";
    let path = str_param(p, "path").filter(|x| !x.trim().is_empty()).ok_or_else(|| bad(CMD, "`path` required"))?.to_string();
    let attributes = match super::mix::attributes_param(p, CMD)? {
        Some(a) => a,
        None if p.get("group").is_some() => {
            let g = find_group(e, p, CMD)?;
            let held = e.session().group(g).map(|g| g.attributes.clone()).unwrap_or_default();
            // A group saved by a newer build can hold names this one can't link; a preset of them
            // couldn't be loaded again, so refuse them as `attributes` would be refused.
            super::mix::attributes_param(&json!({"attributes": held}), CMD)?.unwrap_or_default()
        }
        None => return Err(bad(CMD, "give `attributes` or `group`")),
    };
    let name = str_param(p, "name").map(str::trim).filter(|n| !n.is_empty()).map_or_else(
        || std::path::Path::new(&path).file_stem().map_or_else(|| "Preset".to_string(), |s| s.to_string_lossy().into_owned()),
        str::to_string,
    );
    // Two names can make one file name ("Vox/Lead", "Vox_Lead"): never write over another preset,
    // a preset of a version this build doesn't write, or a file that is no preset (or can't be
    // read), unless asked to.
    // Any file the command could write over counts, even one the read root hides: the check then
    // can't read it, and it is kept.
    if !p.get("replace").and_then(Value::as_bool).unwrap_or(false) && crate::io::writable_entry_found(&path) {
        // A save that stopped partway is put back first, so the preset checked is whole.
        crate::io::recover_interrupted_save(&path)?;
        let held = crate::io::read_text(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(|v| v.get("format").and_then(Value::as_str) == Some(ATTRIBUTE_PRESET_FORMAT));
        let held_name = held.as_ref().and_then(|v| v.get("name").and_then(Value::as_str));
        let held_version = held.as_ref().and_then(|v| v.get("version").and_then(Value::as_u64));
        if held_name != Some(name.as_str()) || held_version != Some(ATTRIBUTE_PRESET_VERSION) {
            let what = match (held_name, held_version) {
                (Some(n), Some(ATTRIBUTE_PRESET_VERSION)) => format!("the preset `{n}`"),
                (Some(n), _) => format!("the preset `{n}` in a version this SoundCraft doesn't write"),
                _ => "a file that is not a preset this SoundCraft reads".to_string(),
            };
            return Err(bad(CMD, format!("`{path}` already holds {what}: pass `replace: true` to write over it")));
        }
    }
    let body = json!({"format": ATTRIBUTE_PRESET_FORMAT, "version": ATTRIBUTE_PRESET_VERSION, "name": name, "attributes": attributes});
    let text = serde_json::to_string_pretty(&body).map_err(|err| crate::EngineError::Io(err.to_string()))?;
    crate::io::write_file_replacing(&path, text.as_bytes())?;
    e.wrote_other_session(std::path::Path::new(&path));
    Ok(json!({"path": path, "name": name, "attributes": attributes}))
}

/// Read a group attribute preset. Names this build can't link are an error that names them, as
/// they are for `track.group`.
fn load_attribute_preset(_: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.group_attributes_load_preset";
    let path = str_param(p, "path").ok_or_else(|| bad(CMD, "`path` required"))?.to_string();
    // A save that stopped partway, as when the app quit mid-write, left the old preset beside it.
    crate::io::recover_interrupted_save(&path)?;
    let text = crate::io::read_text(&path)?;
    let v: Value = serde_json::from_str(&text).map_err(|err| crate::EngineError::Io(format!("{path}: {err}")))?;
    if v.get("format").and_then(Value::as_str) != Some(ATTRIBUTE_PRESET_FORMAT) {
        return Err(crate::EngineError::Io(format!("{path}: not a group attribute preset")));
    }
    match v.get("version").and_then(Value::as_u64) {
        Some(ATTRIBUTE_PRESET_VERSION) => {}
        Some(n) if n > ATTRIBUTE_PRESET_VERSION => {
            return Err(crate::EngineError::Io(format!("{path}: preset version {n} is newer than this SoundCraft reads")));
        }
        _ => return Err(crate::EngineError::Io(format!("{path}: the preset has no version this SoundCraft reads"))),
    }
    let attributes = super::mix::attributes_param(&json!({"attributes": v.get("attributes").cloned().unwrap_or(Value::Null)}), CMD)?
        .ok_or_else(|| crate::EngineError::Io(format!("{path}: the preset lists no attributes")))?;
    let name = v.get("name").and_then(Value::as_str).unwrap_or_default();
    Ok(json!({"path": path, "name": name, "attributes": attributes}))
}

fn has_groups(e: &Engine) -> std::result::Result<(), String> {
    if e.session().groups.is_empty() { Err("the session has no groups".into()) } else { Ok(()) }
}

fn has_free_group_letter(e: &Engine) -> std::result::Result<(), String> {
    has_groups(e)?;
    if free_group_letter(e.session()).is_some() { Ok(()) } else { Err("every group letter is in use".into()) }
}

/// The first letter, a to z, no group has yet.
pub(super) fn free_group_letter(s: &Session) -> Option<char> {
    (b'a'..=b'z').map(char::from).find(|c| !s.groups.iter().any(|g| g.letter == *c))
}

/// The name a copy of the group named `source` gets: "<source> copy", then "<source> copy 2" and
/// so on, the first no group has. The source part is shortened so the suffix always fits within
/// `MAX_NAME_CHARS`, so the name is never cut back into one that is taken.
pub fn duplicate_group_name(s: &Session, source: &str) -> String {
    let max = soundcraft_model::MAX_NAME_CHARS;
    // The command trims a name it is given, so the suggestion is trimmed too, and checked as it will be stored.
    let source = match source.trim() {
        "" => "Group",
        trimmed => trimmed,
    };
    let taken = |n: &str| s.groups.iter().any(|x| x.name == n);
    let mut first = None;
    for i in 1..=s.groups.len() + 1 {
        let suffix = if i == 1 { " copy".to_string() } else { format!(" copy {i}") };
        let mut base = source.to_string();
        soundcraft_model::truncate_chars(&mut base, max.saturating_sub(suffix.chars().count()));
        base.truncate(base.trim_end().len());
        let name = format!("{base}{suffix}");
        if !taken(&name) {
            return name;
        }
        first.get_or_insert(name);
    }
    // More names are taken than there are groups only if names repeat; any of the candidates will do.
    first.unwrap_or_default()
}

/// A copy of a group: its tracks, linking, attributes and active state, under the next free letter
/// and a name no other group has, so `find_group` can still tell them apart. `name`, `tracks`,
/// `edit`, `mix` and `attributes` replace the copied values, as the Create Group dialog submits them.
fn duplicate_group(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.group_duplicate";
    let g = find_group(e, p, CMD)?;
    let s = e.session();
    let Some(letter) = free_group_letter(s) else { return Err(bad(CMD, "every group letter is in use")) };
    let Some(mut copy) = s.groups.iter().find(|x| x.id == g).cloned() else { return Err(bad(CMD, "unknown `group`")) };
    // Cut to length first, then check: two names that differ only past the limit are the same name.
    let name = match str_param(p, "name") {
        Some(n) => {
            let mut n = n.trim().to_string();
            soundcraft_model::truncate_chars(&mut n, soundcraft_model::MAX_NAME_CHARS);
            if n.is_empty() {
                return Err(bad(CMD, "`name` must not be empty"));
            }
            if s.groups.iter().any(|x| x.name == n) {
                return Err(bad(CMD, format!("a group named `{n}` already exists")));
            }
            n
        }
        None => duplicate_group_name(s, &copy.name),
    };
    match p.get("tracks") {
        None => {}
        Some(Value::Array(_)) => {
            let mut t = tracks_param(e, CMD, p)?;
            let mut seen = std::collections::HashSet::new();
            t.retain(|id| seen.insert(*id));
            if t.is_empty() {
                return Err(bad(CMD, "a group needs at least one track"));
            }
            copy.members = t;
        }
        Some(_) => return Err(bad(CMD, "`tracks` must be an array of track ids or names")),
    }
    copy.edit = bool_or(p, "edit", copy.edit);
    copy.mix = bool_or(p, "mix", copy.mix);
    // Omitted, the copy keeps the source's attributes, also any this build does not know.
    if let Some(a) = super::mix::attributes_param(p, CMD)? {
        set_group_attributes(&mut copy, a);
    }
    let s = e.session_mut();
    let id = GroupId(s.alloc());
    let color = s.next_track_color();
    // Turned off by Suspend All Groups, the source comes back on resuming: so does its copy.
    if s.edit.flag(&suspended_flag(g)) {
        s.edit.set_flag(&suspended_flag(id), true);
    }
    s.groups.push(Group { id, name: name.clone(), letter, color, ..copy });
    Ok(json!({"group": id, "name": name, "letter": letter.to_string()}))
}

/// Show a track where the Edit and Mix windows can reach it: un-hide it, and open every folder it
/// sits in. A folder's own row stays as it is: a hidden folder row (Show Only Tracks in Group hides
/// the rows of the folders holding the group) doesn't stop its members showing. A track already
/// shown is left alone, so the call adds no undo step.
/// Refused, changing nothing, whenever the model still wouldn't show the track
/// (`Session::track_shown`), as when it sits deeper than the model shows a track.
fn reveal_track(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.reveal";
    let t = track_param(e, CMD, p, "track")?.ok_or_else(|| bad(CMD, "`track` required"))?;
    // The track and the folders above it, nearest first; 65 covers the deepest a shown track can sit, and stops a cycle.
    let mut chain = Vec::new();
    let mut next = Some(t);
    while let Some(id) = next {
        if chain.len() > 65 || chain.contains(&id) {
            break;
        }
        let Some(track) = e.session().track(id) else { break };
        chain.push(id);
        next = track.folder;
    }
    let too_deep = || bad(CMD, "the track is in folders nested too deeply to show");
    let s = e.session();
    let changes = chain.iter().enumerate().any(|(i, id)| s.track(*id).is_some_and(|tr| if i == 0 { tr.hidden } else { !tr.folder_open }));
    if !changes {
        // No flag stands in the way, but the model may still not show the track (past its depth
        // limit): that is no reveal to report.
        if !s.track(t).is_some_and(|tr| s.track_shown(tr)) {
            return Err(too_deep());
        }
        return Ok(json!({"track": t, "changed": false}));
    }
    let s = e.session_mut();
    for (i, id) in chain.iter().enumerate() {
        if let Some(tr) = s.track_mut(*id) {
            if i == 0 {
                tr.hidden = false;
            } else {
                tr.folder_open = true;
            }
        }
    }
    if !s.track(t).is_some_and(|tr| s.track_shown(tr)) {
        // `execute` puts the session back when a command fails.
        return Err(too_deep());
    }
    Ok(json!({"track": t, "changed": true}))
}

/// The group's tracks, in session order.
fn group_tracks(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    let g = find_group(e, p, cmd)?;
    let s = e.session();
    let members = s.groups.iter().find(|x| x.id == g).map(|x| x.members.clone()).unwrap_or_default();
    Ok(s.tracks.iter().filter(|t| members.contains(&t.id)).map(|t| t.id).collect())
}

/// The edit flag set while [`restore_shown_tracks`] has a view to go back to; `{SHOWN_BEFORE}.<track id>`
/// marks each track that was hidden in it, and `{SHOWN_BEFORE}.closed.<track id>` each closed folder. `{SHOWN_BEFORE}.last.<track id>` is the newest
/// track it knows. Edit flags are saved with the session and undone with the edit.
const SHOWN_BEFORE: &str = "groups_shown_before";

/// Remembers which tracks are hidden, unless an earlier group command already did: a second one in a
/// row still goes back to the view before the first. Tracks made between the two join it as they are now.
fn remember_shown(s: &mut Session) {
    // Ids only grow, so the tracks made since have higher ones.
    let known = last_known(s);
    if s.edit.flag(SHOWN_BEFORE) && known.is_none() {
        return;
    }
    s.edit.set_flag(SHOWN_BEFORE, true);
    if let Some(known) = known {
        s.edit.set_flag(&format!("{SHOWN_BEFORE}.last.{known}"), false);
    }
    let new = |t: &soundcraft_model::Track| known.is_none_or(|known| t.id.0 > known);
    let last = s.tracks.iter().map(|t| t.id.0).chain(known).max().unwrap_or(0);
    s.edit.set_flag(&format!("{SHOWN_BEFORE}.last.{last}"), true);
    for t in s.tracks.iter().filter(|t| new(t) && t.hidden) {
        s.edit.set_flag(&format!("{SHOWN_BEFORE}.{}", t.id.0), true);
    }
    for t in s.tracks.iter().filter(|t| new(t) && t.is_folder() && !t.folder_open) {
        s.edit.set_flag(&format!("{SHOWN_BEFORE}.closed.{}", t.id.0), true);
    }
}

/// The newest track the view to go back to knows.
fn last_known(s: &Session) -> Option<u64> {
    s.edit.flags.iter().find_map(|f| f.strip_prefix(SHOWN_BEFORE)?.strip_prefix(".last.")?.parse().ok())
}

fn forget_shown(s: &mut Session) {
    s.edit.flags.retain(|f| f.strip_prefix(SHOWN_BEFORE).is_none_or(|rest| !rest.is_empty() && !rest.starts_with('.')));
}

fn has_shown_before(e: &Engine) -> std::result::Result<(), String> {
    if e.session().edit.flag(SHOWN_BEFORE) { Ok(()) } else { Err("no group command has changed which tracks are shown".into()) }
}

fn restore_shown_tracks(e: &mut Engine, _: &Value) -> Result<Value> {
    has_shown_before(e).map_err(|why| bad("track.restore_shown", why))?;
    let s = e.session_mut();
    // Ids only grow: a track made since has a higher one, and stays as it is.
    let last = last_known(s);
    for t in s.tracks.iter_mut().filter(|t| last.is_none_or(|last| t.id.0 <= last)) {
        t.hidden = s.edit.flag(&format!("{SHOWN_BEFORE}.{}", t.id.0));
        // Show Only opened the folders holding the group's tracks, and others may have been closed since.
        if t.is_folder() {
            t.folder_open = !s.edit.flag(&format!("{SHOWN_BEFORE}.closed.{}", t.id.0));
        }
    }
    forget_shown(s);
    Ok(json!({"hidden": s.tracks.iter().filter(|t| t.hidden).map(|t| t.id).collect::<Vec<_>>()}))
}

fn hide_group_tracks(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = group_tracks(e, "track.group_hide", p)?;
    let hidden = bool_or(p, "hidden", true);
    if tracks.iter().all(|t| e.session().track(*t).is_none_or(|tr| tr.hidden == hidden)) {
        return Ok(json!({"tracks": tracks, "hidden": hidden, "changed": false}));
    }
    let s = e.session_mut();
    remember_shown(s);
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            tr.hidden = hidden;
        }
    }
    Ok(json!({"tracks": tracks, "hidden": hidden}))
}

/// Every folder holding one of `tracks`, at any level up to the depth the model shows.
fn folders_holding(s: &Session, tracks: &[TrackId]) -> Vec<TrackId> {
    let mut folders = Vec::new();
    for t in tracks {
        // Each track walks its own whole chain: another walk may have stopped at the depth limit part way up a chain
        // this one shares, so a folder already recorded doesn't mean the rest of the chain is.
        let mut walked = Vec::new();
        let mut folder = s.track(*t).and_then(|t| t.folder);
        for _ in 0..64 {
            let Some(parent) = folder.and_then(|id| s.track(id)) else { break };
            if walked.contains(&parent.id) {
                break;
            }
            walked.push(parent.id);
            if !folders.contains(&parent.id) {
                folders.push(parent.id);
            }
            folder = parent.folder;
        }
    }
    folders
}

/// The `(hidden, folder_open)` Show Only Tracks in Group leaves each track with: the group's tracks shown and
/// the folders holding them open; every other track hidden, those folders' own rows too (an open folder shows
/// its tracks even when its own row is hidden).
fn show_only_targets(s: &Session, group: GroupId) -> Vec<(TrackId, bool, bool)> {
    let members = s.groups.iter().find(|g| g.id == group).map(|g| g.members.clone()).unwrap_or_default();
    let folders = folders_holding(s, &members);
    s.tracks.iter().map(|t| (t.id, !members.contains(&t.id), t.folder_open || folders.contains(&t.id))).collect()
}

/// Whether Show Only Tracks in Group would change anything.
pub fn group_show_only_changes(s: &Session, group: GroupId) -> bool {
    show_only_targets(s, group).iter().zip(&s.tracks).any(|(&(_, hidden, open), t)| (hidden, open) != (t.hidden, t.folder_open))
}

/// Whether the view Show Only Tracks in Group would leave shows at least one of the group's tracks,
/// by the rule `Session::track_shown` applies: the track not hidden and every folder above it open,
/// reaching the top within 64 folders. A view without one would only hide every row.
fn group_show_only_shows_a_member(s: &Session, group: GroupId) -> bool {
    let targets: std::collections::HashMap<TrackId, (bool, bool)> =
        show_only_targets(s, group).into_iter().map(|(id, hidden, open)| (id, (hidden, open))).collect();
    let members = s.groups.iter().find(|g| g.id == group).map(|g| g.members.clone()).unwrap_or_default();
    members.iter().any(|m| {
        let Some(track) = s.track(*m) else { return false };
        if targets.get(m).is_none_or(|&(hidden, _)| hidden) {
            return false;
        }
        let mut folder = track.folder;
        for _ in 0..64 {
            let Some(parent) = folder.and_then(|id| s.track(id)) else { return true };
            if !targets.get(&parent.id).is_some_and(|&(_, open)| open) {
                return false;
            }
            folder = parent.folder;
        }
        false
    })
}

/// Whether a menu should offer Show Only Tracks in Group: it would change something, and the view
/// it leaves shows at least one of the group's tracks.
pub fn group_show_only_available(s: &Session, group: GroupId) -> bool {
    group_show_only_changes(s, group) && group_show_only_shows_a_member(s, group)
}

fn show_only_group(e: &mut Engine, p: &Value) -> Result<Value> {
    let group = find_group(e, p, "track.group_show_only")?;
    let tracks = group_tracks(e, "track.group_show_only", p)?;
    // Checked before anything changes: a view with none of the group's tracks in it would hide every row.
    if !group_show_only_shows_a_member(e.session(), group) {
        return Err(bad("track.group_show_only", "none of the group's tracks can be shown: they are in folders nested too deeply"));
    }
    if !group_show_only_changes(e.session(), group) {
        return Ok(json!({"tracks": tracks, "changed": false}));
    }
    let targets = show_only_targets(e.session(), group);
    let mut opened = Vec::new();
    remember_shown(e.session_mut());
    for (t, &(_, hidden, open)) in e.session_mut().tracks.iter_mut().zip(&targets) {
        if open && !t.folder_open {
            opened.push(t.id);
        }
        (t.hidden, t.folder_open) = (hidden, open);
    }
    Ok(json!({"tracks": tracks, "opened": opened}))
}

fn show_all_tracks(e: &mut Engine, _: &Value) -> Result<Value> {
    let mut shown = Vec::new();
    if !e.session().tracks.iter().any(|t| t.hidden) && !e.session().edit.flag(SHOWN_BEFORE) {
        return Ok(json!({"tracks": shown, "changed": false}));
    }
    let s = e.session_mut();
    forget_shown(s);
    for t in &mut s.tracks {
        if t.hidden {
            t.hidden = false;
            shown.push(t.id);
        }
    }
    Ok(json!({"tracks": shown}))
}

fn duplicate(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.duplicate", p)?;
    let (pl, auto, ins, snd) =
        (bool_or(p, "playlists", true), bool_or(p, "automation", true), bool_or(p, "inserts", true), bool_or(p, "sends", true));
    let groups = bool_or(p, "groups", false);
    let s = e.session_mut();
    let folders = summing_folders(s, &tracks);
    let mut out = Vec::new();
    let mut copies = Vec::new();
    let mut copied_clips = Vec::new();
    for t in tracks {
        let Some(idx) = s.track_index(t) else { continue };
        let Some(mut nt) = s.tracks.get(idx).cloned() else { continue };
        nt.id = soundcraft_model::TrackId(s.alloc());
        nt.frozen = false;
        copies.push((t, nt.id));
        nt.name = s.unique_track_name(&format!("{}.dup", nt.name));
        if !pl {
            for p in &mut nt.playlists {
                p.clips.clear();
            }
        } else {
            for p in &mut nt.playlists {
                for c in &mut p.clips {
                    let copied_id = s.new_clip_id();
                    copied_clips.push((c.id, copied_id));
                    c.id = copied_id;
                }
            }
        }
        if !auto {
            nt.automation.clear();
        }
        if !ins {
            (0..nt.mixer.inserts.len()).for_each(|slot| super::mix::empty_insert_slot(&mut nt, slot));
        }
        if !snd {
            // A new track: no pass follows a send of it, so there is no slot to mark.
            (0..nt.mixer.sends.len()).for_each(|slot| {
                super::mix::empty_send_slot(&mut nt, slot);
            });
        }
        if groups {
            for group in &mut s.groups {
                if group.members.contains(&t) {
                    group.members.push(nt.id);
                }
            }
        }
        out.push(nt.id);
        let midi = midi_settings_of_copy(&s.edit, t, nt.id, 1.0);
        s.edit.values.extend(midi);
        let key_names = super::key_names::key_names_of_copy(&s.edit, t, nt.id);
        s.edit.flags.extend(key_names);
        // The copy plays to the same MIDI output as the original.
        if let Some(midi) = soundcraft_model::MidiOutput::of(&s.edit, t).map(|o| (o.device.to_string(), o.channel)) {
            soundcraft_model::MidiOutput::store(&mut s.edit, nt.id, Some(soundcraft_model::MidiOutput { device: &midi.0, channel: midi.1 }));
        }
        let safe = crate::record_safe::is_on(s, t);
        crate::record_safe::set(s, nt.id, safe);
        // A folder's copy lands after the folder's members: `Engine::execute` restores folder order.
        s.tracks.insert((idx + 1).min(s.tracks.len()), nt);
    }
    separate_copied_folders(s, &folders, &copies);
    crate::selection_repeat::duplicate_whole_clip_metadata(s, &copied_clips)?;
    s.edit.selected_tracks = out.clone();
    e.new_plugin_instances(&out);
    Ok(json!({"tracks": out}))
}

/// The routing folders among `tracks` that hear a bus one of them sums its members on, each with that bus. A folder that
/// only tracks outside it feed, such as a converted effect return, sums nothing on its bus: unless another of `tracks`
/// does, it isn't among them, and its copy hears these tracks too, like the copy of an Aux Input. Of the folders that
/// hear one bus, the one that it has its name from comes first.
pub(super) fn summing_folders(s: &Session, tracks: &[TrackId]) -> Vec<(TrackId, soundcraft_model::BusId)> {
    let feeds = |t: &Track, bus: &Route| t.mixer.output == *bus || t.mixer.sends.iter().flatten().any(|send| send.target == *bus);
    let sums = |folder: TrackId, bus: soundcraft_model::BusId| {
        s.tracks.iter().any(|t| feeds(t, &Route::Bus(bus)) && in_folder(s, t.id, folder)) || !bus_used_beyond_folder(s, bus, &[folder], folder)
    };
    let names = |folder: TrackId, bus: soundcraft_model::BusId| {
        s.track(folder).zip(s.bus(bus)).is_some_and(|(folder, bus)| bus_named_after(&bus.name, &folder.name))
    };
    let owned: Vec<_> = tracks.iter().filter_map(|t| Some((*t, owned_folder_bus(s, *t)?))).collect();
    let summed: Vec<_> = owned.iter().filter(|(folder, bus)| sums(*folder, *bus)).map(|(_, bus)| *bus).collect();
    let mut folders: Vec<_> = owned.into_iter().filter(|(_, bus)| summed.contains(bus)).collect();
    folders.sort_by_key(|(folder, bus)| !names(*folder, *bus));
    folders
}

/// Gives the copy of each of `folders` a bus of its own, and puts the copies of its members into it: on the original's
/// bus it would play the members a second time. The copies of folders that hear one bus still do. `copies` holds each
/// duplicated track with its copy.
fn separate_copied_folders(s: &mut Session, folders: &[(TrackId, soundcraft_model::BusId)], copies: &[(TrackId, TrackId)]) {
    let copy_of = |track: TrackId| copies.iter().find(|(original, _)| *original == track).map(|(_, copy)| *copy);
    for (_, copy) in copies {
        if let Some(track) = s.track_mut(*copy)
            && let Some(folder) = track.folder.and_then(copy_of)
        {
            track.folder = Some(folder);
        }
    }
    let mut busses: std::collections::BTreeMap<u64, soundcraft_model::BusId> = Default::default();
    for (folder, bus) in folders {
        let Some(copy) = copy_of(*folder) else { continue };
        let Some(name) = s.track(copy).map(|track| track.name.clone()) else { continue };
        let own = busses.entry(bus.0).or_insert_with(|| {
            let format = s.bus(*bus).map_or(ChannelFormat::Stereo, |bus| bus.format);
            let bus_name = unique_folder_bus_name(s, &format!("{name} Bus"), None);
            s.add_bus(&bus_name, format)
        });
        let own = Route::Bus(*own);
        for (_, member) in copies {
            let inside = in_folder(s, *member, copy);
            let Some(track) = s.track_mut(*member).filter(|_| inside) else { continue };
            let sends = track.mixer.sends.iter_mut().flatten().map(|send| &mut send.target);
            for route in [&mut track.mixer.input, &mut track.mixer.output].into_iter().chain(sends) {
                if *route == Route::Bus(*bus) {
                    *route = own.clone();
                }
            }
        }
        if let Some(track) = s.track_mut(copy) {
            track.mixer.input = own;
        }
    }
}

fn set_record_input(e: &mut Engine, input_only: bool) -> usize {
    let mut n = 0;
    for t in &mut e.runtime_session_mut().tracks {
        if t.mixer.record_arm {
            t.mixer.input_monitor = input_only;
            n += 1;
        }
    }
    n
}

#[cfg(test)]
thread_local! {
    static TEST_SPLIT_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}
fn split_budget() -> usize {
    #[cfg(test)]
    if let Some(n) = TEST_SPLIT_BUDGET.with(std::cell::Cell::get) {
        return n;
    }
    crate::io::MAX_IMPORT_SAMPLES
}
#[cfg(test)]
pub(crate) struct SplitBudget;
#[cfg(test)]
impl SplitBudget {
    pub(crate) fn set(samples: usize) -> SplitBudget {
        TEST_SPLIT_BUDGET.with(|l| l.set(Some(samples)));
        SplitBudget
    }
}
#[cfg(test)]
impl Drop for SplitBudget {
    fn drop(&mut self) {
        TEST_SPLIT_BUDGET.with(|l| l.set(None));
    }
}
/// Refuses a split that would copy too much audio. Returns how many channels it copies.
fn split_preflight(s: &Session, tracks: &[TrackId]) -> Result<usize> {
    let id = "track.split_into_mono";
    let budget = split_budget();
    let mut seen = std::collections::BTreeSet::new();
    let mut total = 0usize;
    for t in tracks {
        let Some(src) = s.track(*t) else { continue };
        if src.channels() < 2 || src.kind != TrackKind::Audio {
            continue;
        }
        for ch in 0..src.channels() {
            for c in src.clips() {
                let ClipContent::Audio { source, .. } = &c.content else { continue };
                let Some(audio) = s.pool.get(*source) else { continue };
                let channels = audio.buffer.channels.len();
                if channels < 2 || !seen.insert((*source, ch % channels)) {
                    continue;
                }
                let frames = soundcraft_mix::source_frames(audio);
                let decode = if soundcraft_mix::streamed(audio).is_some() { frames.saturating_mul(channels) } else { 0 };
                let peak = total.saturating_add(decode).saturating_add(frames);
                total = total.saturating_add(frames);
                if peak > budget {
                    return Err(bad(id, "split would copy too much audio"));
                }
            }
        }
    }
    Ok(seen.len())
}

/// Hands channel `ch` of `audio` to `out` a block at a time.
fn one_channel(audio: &soundcraft_model::SourceAudio, ch: usize, out: &mut crate::io::RenderOut) -> Result<()> {
    let missing = || bad("track.split_into_mono", "source channel unavailable");
    let Some(st) = soundcraft_mix::streamed(audio) else {
        return crate::io::copy_blocks(std::slice::from_ref(audio.buffer.channels.get(ch).ok_or_else(missing)?), out);
    };
    let mut stopped = None;
    let read = st.for_each_block(&mut |block| {
        let one = block.get(ch).ok_or_else(|| "source channel unavailable".to_string())?;
        out(std::slice::from_ref(one), one.len()).map_err(|err| {
            let why = err.to_string();
            stopped = Some(err);
            why
        })
    });
    match stopped {
        Some(err) => Err(err),
        None => read.map_err(|err| bad("track.split_into_mono", err)),
    }
}

/// The two mono audio tracks to merge out of `tracks`, upper one first; at least one has a clip that sounds.
fn mono_pair(s: &Session, tracks: &[TrackId]) -> std::result::Result<(TrackId, TrackId), String> {
    let mut found = s.tracks.iter().filter(|t| tracks.contains(&t.id));
    match (found.next(), found.next(), found.next()) {
        (Some(a), Some(b), None) if [a, b].iter().all(|t| t.kind == TrackKind::Audio && t.channels() == 1) => {
            let sounds = [a, b].iter().any(|t| t.clips().iter().any(|c| !c.muted && c.length > 0 && c.end() > 0));
            if sounds { Ok((a.id, b.id)) } else { Err("the tracks have no clips to merge".into()) }
        }
        _ => Err("select two mono audio tracks".into()),
    }
}

/// Whether Merge into Stereo takes `tracks` (ids): two mono audio tracks.
pub fn can_merge_to_stereo(s: &Session, tracks: &[u64]) -> bool {
    mono_pair(s, &tracks.iter().copied().map(TrackId).collect::<Vec<_>>()).is_ok()
}

fn has_mono_pair(e: &Engine) -> std::result::Result<(), String> {
    mono_pair(e.session(), &e.session().edit.selected_tracks).map(|_| ())
}

/// `name` without a closing L or R that a separator sets off ("Piano.L", "Piano R"), and whether it was an L.
fn stereo_side(name: &str) -> Option<(&str, bool)> {
    let base = name.strip_suffix(['L', 'R', 'l', 'r'])?;
    let trimmed = base.trim_end_matches(['.', '-', '_', ' ']);
    (!trimmed.is_empty() && trimmed.len() < base.len()).then_some((trimmed, name.ends_with(['L', 'l'])))
}

fn merge_to_stereo(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.merge_to_stereo";
    let tracks = tracks_required(e, id, p)?;
    let (upper, lower) = mono_pair(e.session(), &tracks).map_err(|why| bad(id, why))?;
    let name = |t: TrackId| e.session().track(t).map_or("", |t| t.name.as_str());
    let (left, right, name) = match (stereo_side(name(upper)), stereo_side(name(lower))) {
        (Some((a, false)), Some((b, true))) if a == b => (lower, upper, a.to_owned()),
        (Some((a, true)), Some((b, false))) if a == b => (upper, lower, a.to_owned()),
        _ => (upper, lower, name(upper).to_owned()),
    };
    let new = crate::io::merge_to_stereo(e, id, left, right, &name)?;
    let s = e.session_mut();
    let mut fresh = Vec::new();
    let mut plugins = 0;
    if let (Some(l), Some(r)) = (s.track(left).cloned(), s.track(right).cloned())
        && let Some(track) = s.track_mut(new)
    {
        fresh = super::merge_strip::join(track, &l, &r);
        plugins = [l, r].iter().flat_map(|t| t.mixer.inserts.iter().flatten()).count();
    }
    // In the lower track's folder, and through its output, which is the bus of a folder that sums its tracks.
    let (folder, output) = s.track(lower).map_or((None, Route::Main), |t| (t.folder, t.mixer.output.clone()));
    if let Some(from) = s.track_index(new) {
        let mut track = s.tracks.remove(from);
        track.folder = folder;
        track.mixer.output = output;
        let at = s.track_index(lower).map_or(from, |i| i + 1);
        s.tracks.insert(at.min(s.tracks.len()), track);
    }
    s.edit.selected_tracks = vec![new];
    s.edit.selected_clips.clear();
    Ok(json!({"track": new, "left": left, "right": right, "started_fresh": fresh, "plugins_left_out": plugins}))
}

/// Give `new`, the mono track of channel `ch` of `src`, everything of `src` that shapes the mix except its plug-ins: a stereo
/// plug-in doesn't sound the same on each side alone. What belongs to recording stays that of a new track.
fn keep_strip_of_channel(new: &mut Track, src: &Track, ch: usize) {
    let stereo = src.channels() == 2;
    let side = if ch == 0 { -1.0 } else { 1.0 };
    let pan = if stereo { src.mixer.pan.get(ch).copied().unwrap_or(side) } else { side };
    // The mixer puts the two sides of a stereo track one step left and right of its surround position and gives each half
    // of the LFE send, so a mono track for each side can stand in the same place.
    let place = |position: Option<soundcraft_model::SurroundPan>| {
        position.filter(|_| stereo).map(|p| soundcraft_model::SurroundPan {
            x: (p.x + side).clamp(-1.0, 1.0),
            lfe_db: p.lfe_db.min(12.0) - 6.0206,
            ..p
        })
    };
    let own = std::mem::replace(&mut new.mixer, src.mixer.clone());
    new.mixer.input = own.input;
    new.mixer.record_arm = own.record_arm;
    new.mixer.input_monitor = own.input_monitor;
    new.mixer.inserts = own.inserts;
    new.mixer.surround = place(src.mixer.surround);
    new.mixer.pan = vec![pan];
    if !stereo {
        // A send of a surround track folds or places every channel in its own way, which one pan can't say. Without it the
        // centre, the surrounds and the LFE channel would all go hard right.
        new.mixer.sends.fill(None);
    }
    for send in new.mixer.sends.iter_mut().flatten() {
        // A stereo send puts the channels hard left and right, whatever its own pan says.
        send.pan = side;
        send.surround = place(send.surround.take());
    }
    new.automation = src
        .automation
        .iter()
        .filter_map(|lane| {
            let param = match &lane.param {
                AutoParam::Pan(panner) if stereo && usize::from(*panner) == ch => AutoParam::Pan(0),
                // The other side's panner, and the pan of a stereo send, which does nothing there.
                AutoParam::Pan(_) | AutoParam::SendPan(_) => return None,
                AutoParam::SendLevel(_) | AutoParam::SendMute(_) if !stereo => return None,
                param @ AutoParam::Plugin { .. } if *param != super::track_more::trim_param() => return None,
                param => param.clone(),
            };
            Some(AutomationLane { param, ..lane.clone() })
        })
        .collect();
    new.folder = src.folder;
    new.inactive = src.inactive;
    new.ticks_timebase = src.ticks_timebase;
    new.elastic.clone_from(&src.elastic);
}

fn split_mono(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.split_into_mono", p)?;
    let copies = split_preflight(e.session(), &tracks)?.max(1) as f32;
    let folder = crate::io::RenderFolder::for_session(e);
    let s = e.session_mut();
    let mut out = Vec::new();
    let mut mono_sources = std::collections::BTreeMap::new();
    let mut copied_samples = 0usize;
    let mut plugins = 0;
    for t in tracks {
        let Some(src) = s.track(t).cloned() else { continue };
        if src.channels() < 2 || src.kind != TrackKind::Audio {
            continue;
        }
        plugins += src.mixer.inserts.iter().flatten().count();
        for ch in 0..src.channels() {
            let suffix = match (src.channels(), ch) {
                (2, 0) => "L".to_string(),
                (2, 1) => "R".to_string(),
                _ => format!("{}", ch + 1),
            };
            let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&format!("{}.{suffix}", src.name)));
            crate::no_input::assign_first_input(s, id);
            let mut clips = src.clips().to_vec();
            for c in &mut clips {
                c.id = crate::clip_effects::id_for_copy(s, c.id);
                if let ClipContent::Audio { source, .. } = &mut c.content {
                    let audio =
                        s.pool.get(*source).ok_or_else(|| bad("track.split_into_mono", format!("audio unavailable for clip `{}`", c.name)))?;
                    let channels = audio.buffer.channels.len();
                    if channels == 0 {
                        return Err(bad("track.split_into_mono", format!("audio has no channels for clip `{}`", c.name)));
                    }
                    // Match the renderer's channel wrapping when a track is wider than its source.
                    // An already-mono source can be shared without copying it.
                    if channels > 1 {
                        let key = (*source, ch % channels);
                        let mono = if let Some(&id) = mono_sources.get(&key) {
                            id
                        } else {
                            // (the channels of audio held in memory needn't be equally long)
                            let frames = audio.buffer.channels.get(key.1).map(Vec::len).filter(|&n| n > 0);
                            let frames = frames.unwrap_or_else(|| soundcraft_mix::source_frames(audio));
                            copied_samples = copied_samples
                                .checked_add(frames)
                                .filter(|&n| n <= split_budget())
                                .ok_or_else(|| bad("track.split_into_mono", "split would copy too much audio"))?;
                            // Keep the full channel: the cloned clips retain their offsets, stretch,
                            // gain and fades, and every reader sees genuine mono media (including saves).
                            let run = |out: &mut crate::io::RenderOut| one_channel(audio, key.1, out);
                            let original = s.source(*source);
                            let name = format!("{}.{suffix}.wav", original.map_or(c.name.as_str(), |source| source.name.as_str()));
                            let time_reference = original.map_or(0, |source| source.time_reference);
                            let render = crate::io::Render { name: &name, channels: 1, frames, run: &run };
                            let done = mono_sources.len() as f32;
                            let mono = part(done / copies, (done + 1.0) / copies, || crate::io::render_audio(s, folder.as_ref(), &render))?;
                            let id = crate::io::add_rendered(s, &name, mono);
                            if let Some(source) = s.sources.iter_mut().find(|source| source.id == id) {
                                source.time_reference = time_reference;
                            }
                            mono_sources.insert(key, id);
                            id
                        };
                        *source = mono;
                    }
                }
                c.name = format!("{}.{suffix}", c.name);
            }
            if let Some(tr) = s.track_mut(id) {
                keep_strip_of_channel(tr, &src, ch);
                if let Some(pl) = tr.playlist_mut() {
                    pl.clips = clips;
                }
            }
            out.push(id);
        }
    }
    Ok(json!({"tracks": out, "plugins_left_out": plugins}))
}

fn flag(
    e: &mut Engine,
    p: &Value,
    cmd: &str,
    set: fn(&mut soundcraft_model::Track, bool),
    get: fn(&soundcraft_model::Track) -> bool,
) -> Result<Value> {
    let tracks = tracks_required(e, cmd, p)?;
    let explicit = p.get("inactive").or_else(|| p.get("hidden")).or_else(|| p.get("value")).or_else(|| p.get("ticks")).and_then(Value::as_bool);
    let s = e.session_mut();
    let target = explicit.unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(get)));
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            set(tr, target);
        }
    }
    Ok(json!({"value": target, "tracks": tracks}))
}

/// A routing folder owns its summing bus; never reuse a user bus with the same name, which [`Session::add_bus`] compares
/// without case.
pub(super) fn unique_folder_bus_name(s: &Session, base: &str, own: Option<soundcraft_model::BusId>) -> String {
    let used = |name: &str| s.busses.iter().any(|bus| bus.name.eq_ignore_ascii_case(name) && Some(bus.id) != own);
    unused_bus_name(base, s.busses.len(), used)
}

/// `base`, or that with the first number from 2 on, whichever is the first that isn't `used`. At most `count` names are.
pub(super) fn unused_bus_name(base: &str, count: usize, used: impl Fn(&str) -> bool) -> String {
    for suffix in 1..=count.saturating_add(2) {
        let candidate = if suffix == 1 { base.to_string() } else { format!("{base} {suffix}") };
        if !used(&candidate) {
            return candidate;
        }
    }
    format!("{base} {}", count.saturating_add(3))
}

fn move_to_folder(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.move_to_new_folder", p)?;
    let name = str_param(p, "name").map(str::to_string);
    let s = e.session_mut();
    // A folder keeps its own members, also when some of them are selected with it. Folders that hold each other, from a
    // damaged session, are inside one another, so neither one carries the other: all the selected ones move.
    let tracks: Vec<TrackId> =
        tracks.iter().copied().filter(|track| !tracks.iter().any(|root| in_folder(s, *track, *root) && !in_folder(s, *root, *track))).collect();
    let first_idx = tracks.iter().filter_map(|t| s.track_index(*t)).min().unwrap_or(0);
    // Surround tracks keep their channels on the way through: the folder has their format, or the main output's when it
    // differs between the tracks. The mix goes there anyway, while one of the others may lack a channel.
    // A mono or stereo track with a surround pan plays in the main output's speakers, so it counts as one of those.
    let main = s.main_format();
    let mut formats =
        tracks.iter().filter_map(|t| s.track(*t)).map(|t| if t.format.channels() <= 2 && t.mixer.surround.is_some() { main } else { t.format });
    let first = formats.next().unwrap_or(ChannelFormat::Stereo);
    let (mut same, mut wide) = (true, first.channels() > 2);
    for f in formats {
        same &= f == first;
        wide |= f.channels() > 2;
    }
    let format = match (wide, same) {
        (false, _) => ChannelFormat::Stereo,
        (true, true) => first,
        (true, false) => main,
    };
    let fid = s.add_track(TrackKind::Folder, format, Some(name.as_deref().unwrap_or("Folder")));
    // Place the folder above its first member.
    if let Some(i) = s.track_index(fid) {
        let f = s.tracks.remove(i);
        s.tracks.insert(first_idx.min(s.tracks.len()), f);
    }
    // A routing folder sums its members through its own bus.
    let fname = s.track(fid).map(|x| x.name.clone()).unwrap_or_else(|| "Folder".into());
    let bus_name = unique_folder_bus_name(s, &format!("{fname} Bus"), None);
    let bus = s.add_bus(&bus_name, format);
    if let Some(f) = s.track_mut(fid) {
        f.mixer.input = Route::Bus(bus);
    }
    for t in &tracks {
        let old_bus = s.track(*t).and_then(|track| track.folder).and_then(|parent| folder_bus(s, parent));
        if let Some(tr) = s.track_mut(*t) {
            tr.folder = Some(fid);
        }
        for id in summed_with(s, *t) {
            if let Some(tr) = s.track_mut(id) {
                follow_folder_bus(tr, old_bus.as_ref(), Some(&Route::Bus(bus)));
            }
        }
    }
    // A new folder made among another folder's members sits at the top level; `Engine::execute`
    // then moves it after that folder's remaining members.
    place_under(s, fid, &tracks);
    Ok(json!({"folder": fid, "bus": bus}))
}

/// Whether `track` sits inside `folder`, directly or through nested folders.
fn in_folder(s: &Session, track: TrackId, folder: TrackId) -> bool {
    crate::folders::is_inside(s, track, folder)
}

/// Keep a folder's members together immediately below it, preserving their relative order.
fn place_under(s: &mut Session, folder: TrackId, tracks: &[TrackId]) {
    // Moving a folder also moves its complete subtree as one stable block.
    let moved: Vec<_> = s
        .tracks
        .iter()
        .filter(|track| track.id != folder && (tracks.contains(&track.id) || tracks.iter().any(|root| in_folder(s, track.id, *root))))
        .cloned()
        .collect();
    let moved_ids: Vec<_> = moved.iter().map(|track| track.id).collect();
    s.tracks.retain(|track| !moved_ids.contains(&track.id));
    let ids: Vec<TrackId> = s.tracks.iter().map(|track| track.id).collect();
    let Some(folder_index) = ids.iter().position(|track| *track == folder) else { return };
    let mut insert_at = folder_index + 1;
    while ids.get(insert_at).is_some_and(|track| in_folder(s, *track, folder)) {
        insert_at += 1;
    }
    for (offset, track) in moved.into_iter().enumerate() {
        s.tracks.insert((insert_at + offset).min(s.tracks.len()), track);
    }
}

/// New tracks go below the lowest selected track and its folder contents, like Pro Tools, and
/// join that track's folder; with nothing selected they stay at the end. Masters stay last. The
/// engine then keeps each folder's block whole (see [`crate::folders`]).
fn place_after_selection(s: &mut Session, created: &[TrackId]) {
    let Some(anchor) = s.tracks.iter().rev().find(|t| s.edit.selected_tracks.contains(&t.id) && !created.contains(&t.id)).map(|t| t.id) else {
        return;
    };
    let parent = s.track(anchor).and_then(|t| t.folder);
    let moved: Vec<_> = s.tracks.iter().filter(|t| created.contains(&t.id) && t.kind != TrackKind::Master).cloned().collect();
    s.tracks.retain(|t| !created.contains(&t.id) || t.kind == TrackKind::Master);
    // Below the anchor's block, or above a selected master and the masters beside it that sit directly above it.
    let at = if s.track(anchor).is_some_and(|t| t.kind == TrackKind::Master) {
        let other = |t: &Track| t.kind != TrackKind::Master || t.folder != parent;
        s.track_index(anchor).map(|index| s.tracks.iter().take(index).rposition(other).map_or(0, |above| above + 1))
    } else {
        crate::folders::track_block(s, anchor).map(|block| block.end)
    };
    let at = at.unwrap_or(s.tracks.len());
    let bus = parent.and_then(|folder| folder_bus(s, folder));
    for (offset, mut track) in moved.into_iter().enumerate() {
        track.folder = parent;
        if let Some(bus) = &bus
            && track.mixer.output == Route::Main
        {
            track.mixer.output = bus.clone();
        }
        s.tracks.insert(at + offset, track);
    }
}

/// The bus the members of `folder` sum through: a routing folder's own. A basic folder has none,
/// whatever its input says, so its members play into the nearest routing folder around it (walks at
/// most 64 levels), and through their own outputs when there is none.
pub(super) fn folder_bus(s: &Session, folder: TrackId) -> Option<Route> {
    let mut folder = s.track(folder)?;
    for _ in 0..64 {
        if folder.kind != TrackKind::BasicFolder {
            break;
        }
        folder = s.track(folder.folder?)?;
    }
    Some(&folder.mixer.input).filter(|route| folder.kind == TrackKind::Folder && matches!(route, Route::Bus(_))).cloned()
}

/// `head` and the tracks that play into the same folder bus as it: a basic folder has no bus of
/// its own, so its members, also through further basic folders, go where it goes.
fn summed_with(s: &Session, head: TrackId) -> Vec<TrackId> {
    let basic = |id: TrackId| s.track(id).is_some_and(|track| track.kind == TrackKind::BasicFolder);
    let mut out = vec![head];
    if !basic(head) {
        return out;
    }
    let mut members: std::collections::HashMap<TrackId, Vec<TrackId>> = std::collections::HashMap::new();
    for track in &s.tracks {
        if let Some(folder) = track.folder {
            members.entry(folder).or_default().push(track.id);
        }
    }
    let mut open = vec![head];
    while let Some(folder) = open.pop() {
        // Taken out, so a folder cycle ends.
        for id in members.remove(&folder).unwrap_or_default() {
            if id != head {
                out.push(id);
            }
            if basic(id) {
                open.push(id);
            }
        }
    }
    out
}

/// Route a track whose folder bus changed from `old` to `new`: an output on the old bus follows,
/// to Main without a new one, and one on Main joins the new bus. Any other output is the user's own.
fn follow_folder_bus(track: &mut Track, old: Option<&Route>, new: Option<&Route>) {
    if old != new && (old == Some(&track.mixer.output) || track.mixer.output == Route::Main) {
        track.mixer.output = new.cloned().unwrap_or(Route::Main);
    }
}

/// The summing bus owned by a routing folder.
fn owned_folder_bus(s: &Session, folder: TrackId) -> Option<soundcraft_model::BusId> {
    let folder = s.track(folder).filter(|track| track.kind == TrackKind::Folder)?;
    match folder.mixer.input {
        Route::Bus(id) => Some(id),
        _ => None,
    }
}

/// Whether a bus is still routed through by a track that survives deleting
/// `deleted`, ignoring the output slots of `folder`'s own members, which the
/// delete reroutes to the parent folder's bus. A folder owns its input bus
/// only when this is false: `track.input` or a session file can point a
/// folder at a bus that other tracks already use (#914).
fn bus_used_beyond_folder(s: &Session, bus: soundcraft_model::BusId, deleted: &[TrackId], folder: TrackId) -> bool {
    let route = Route::Bus(bus);
    s.tracks.iter().filter(|track| !deleted.contains(&track.id)).any(|track| {
        track.mixer.input == route
            || track.mixer.sends.iter().flatten().any(|send| send.target == route)
            || (track.mixer.output == route && !in_folder(s, track.id, folder))
    })
}

/// Keep only the selected roots so selecting a folder and one of its children preserves the subtree.
fn root_tracks(s: &Session, tracks: Vec<TrackId>) -> Vec<TrackId> {
    tracks.iter().copied().filter(|track| !tracks.iter().any(|root| root != track && in_folder(s, *track, *root))).collect()
}

fn move_into_folder(e: &mut Engine, p: &Value) -> Result<Value> {
    let folder = track_param(e, "track.move_to_folder", p, "folder")?.ok_or_else(|| bad("track.move_to_folder", "`folder` required"))?;
    let tracks = tracks_required(e, "track.move_to_folder", p)?;
    let session = e.session_mut();
    if !session.track(folder).is_some_and(Track::is_folder) {
        return Err(bad("track.move_to_folder", "`folder` is not a folder track"));
    }
    // A folder cannot go inside itself or one of its descendants.
    let tracks: Vec<TrackId> = tracks.into_iter().filter(|track| *track != folder && !in_folder(session, folder, *track)).collect();
    let tracks = root_tracks(session, tracks);
    if tracks.is_empty() {
        return Err(bad("track.move_to_folder", "nothing to move into that folder"));
    }
    let bus = folder_bus(session, folder);
    for track in &tracks {
        let old_bus = session.track(*track).and_then(|track| track.folder).and_then(|parent| folder_bus(session, parent));
        if let Some(moved) = session.track_mut(*track) {
            moved.folder = Some(folder);
        }
        for id in summed_with(session, *track) {
            if let Some(moved) = session.track_mut(id) {
                follow_folder_bus(moved, old_bus.as_ref(), bus.as_ref());
            }
        }
    }
    place_under(session, folder, &tracks);
    Ok(json!({"folder": folder, "moved": tracks.len()}))
}

fn remove_from_folder(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.remove_from_folder", p)?;
    let session = e.session_mut();
    let tracks = root_tracks(session, tracks);
    let mut removed = 0;
    for track in &tracks {
        let Some(folder) = session.track(*track).and_then(|track| track.folder) else { continue };
        let bus = folder_bus(session, folder);
        let parent = session.track(folder).and_then(|folder| folder.folder);
        let parent_bus = parent.and_then(|parent| folder_bus(session, parent));
        if let Some(moved) = session.track_mut(*track) {
            moved.folder = parent;
            removed += 1;
        }
        for id in summed_with(session, *track) {
            // Only what played into the folder moves up: an output on Main stays there.
            if let Some(moved) = session.track_mut(id).filter(|moved| bus.as_ref() == Some(&moved.mixer.output)) {
                follow_folder_bus(moved, bus.as_ref(), parent_bus.as_ref());
            }
        }
        let moved: Vec<_> =
            session.tracks.iter().filter(|candidate| candidate.id == *track || in_folder(session, candidate.id, *track)).cloned().collect();
        let moved_ids: Vec<_> = moved.iter().map(|candidate| candidate.id).collect();
        session.tracks.retain(|candidate| !moved_ids.contains(&candidate.id));
        if let Some(folder_index) = session.track_index(folder) {
            let mut insert_at = folder_index + 1;
            while session.tracks.get(insert_at).is_some_and(|candidate| in_folder(session, candidate.id, folder)) {
                insert_at += 1;
            }
            for (offset, moved) in moved.into_iter().enumerate() {
                session.tracks.insert((insert_at + offset).min(session.tracks.len()), moved);
            }
        }
    }
    Ok(json!({"removed": removed}))
}

fn change_width(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.change_width", p)?;
    let f = str_param(p, "format").and_then(ChannelFormat::from_id).ok_or_else(|| bad("track.change_width", "`format` required"))?;
    // Nothing changes when every track has the width already (or is missing): no revision, no Undo step.
    if tracks.iter().all(|t| e.session().track(*t).is_none_or(|tr| tr.format == f)) {
        return Ok(json!({"format": f}));
    }
    let before = e.session_arc();
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            set_width(tr, f);
        }
    }
    e.replace_rewidened_states(&before);
    Ok(json!({"format": f}))
}

/// Gives the track width `f`. Between mono and stereo the pan and its automation keep their place; the other widths take
/// their default pan.
pub(super) fn set_width(tr: &mut soundcraft_model::Track, f: ChannelFormat) {
    if tr.format == f {
        return;
    }
    let pan = match (tr.format, f) {
        (ChannelFormat::Mono, ChannelFormat::Stereo) => super::width_pan::to_stereo(tr),
        (ChannelFormat::Stereo, ChannelFormat::Mono) => super::width_pan::to_mono(tr),
        _ => soundcraft_model::Mixer::new(f).pan,
    };
    tr.format = f;
    tr.mixer.pan = pan;
}

/// The nearest ancestor folder of `folder` that is not itself being deleted (walks at most 64 levels).
fn surviving_parent(s: &Session, deleted: &[TrackId], folder: TrackId) -> Option<TrackId> {
    let mut parent = s.track(folder).and_then(|folder| folder.folder);
    for _ in 0..64 {
        match parent {
            Some(candidate) if deleted.contains(&candidate) => parent = s.track(candidate).and_then(|folder| folder.folder),
            _ => break,
        }
    }
    parent
}

/// Clear inputs and sends that used the removed bus; outputs that used it move to `replacement`.
fn reroute_deleted_bus(s: &mut Session, bus: soundcraft_model::BusId, replacement: &Route) {
    for track in &mut s.tracks {
        if track.mixer.input == Route::Bus(bus) {
            track.mixer.input = Route::None;
        }
        if track.mixer.output == Route::Bus(bus) {
            track.mixer.output = replacement.clone();
        }
        for send in &mut track.mixer.sends {
            if send.as_ref().is_some_and(|send| send.target == Route::Bus(bus)) {
                *send = None;
            }
        }
    }
}

fn delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.delete", p)?;
    let s = e.session_mut();
    let removed_busses: Vec<_> = tracks
        .iter()
        .filter_map(|folder| {
            let bus = owned_folder_bus(s, *folder)?;
            let parent = surviving_parent(s, &tracks, *folder);
            let replacement = parent.and_then(|parent| folder_bus(s, parent)).unwrap_or(Route::Main);
            // A bus that surviving tracks route through is shared, not the
            // folder's own: keep it, and every route to it, when the folder
            // goes (#914).
            (!bus_used_beyond_folder(s, bus, &tracks, *folder)).then_some((bus, replacement))
        })
        .collect();
    // Promote children of deleted folders and repair only routes that used the deleted
    // folder's own bus. Custom outputs remain untouched.
    let mut promoted = Vec::new();
    for child in &s.tracks {
        if tracks.contains(&child.id) {
            continue;
        }
        let Some(folder) = child.folder.filter(|folder| tracks.contains(folder)) else { continue };
        let parent = surviving_parent(s, &tracks, folder);
        promoted.push((child.id, folder_bus(s, folder), parent, parent.and_then(|parent| folder_bus(s, parent))));
    }
    for (child, old_bus, parent, parent_bus) in promoted {
        if let Some(child) = s.track_mut(child) {
            child.folder = parent;
            if old_bus.as_ref() == Some(&child.mixer.output) {
                child.mixer.output = parent_bus.unwrap_or(Route::Main);
            }
        }
    }
    let deleted = s.tracks.iter().filter(|t| tracks.contains(&t.id));
    let clips: Vec<ClipId> = deleted.flat_map(|t| &t.playlists).flat_map(|p| &p.clips).map(|c| c.id).collect();
    s.tracks.retain(|t| !tracks.contains(&t.id));
    crate::edit::forget_performances(s, &clips);
    s.edit.selected_tracks.retain(|t| !tracks.contains(t));
    drop_settings_without_a_track(s);
    for g in &mut s.groups {
        g.members.retain(|t| !tracks.contains(t));
    }
    // An input from one of its instrument's outputs goes with it.
    for t in &mut s.tracks {
        if matches!(&t.mixer.input, Route::Instrument { track, .. } if tracks.contains(track)) {
            t.mixer.input = Route::None;
        }
    }
    // So do its own markers.
    s.markers.retain(|m| m.track.is_none_or(|t| !tracks.contains(&t)));
    for (bus, replacement) in removed_busses {
        s.busses.retain(|candidate| candidate.id != bus);
        reroute_deleted_bus(s, bus, &replacement);
    }
    Ok(json!({"deleted": tracks.len()}))
}

/// Whether `bus`, which `folder` hears, is renamed with it. If another folder hears it too, as with the copy of an effect
/// return, that takes a name that it has from this one.
fn bus_name_follows(s: &Session, bus: soundcraft_model::BusId, folder: TrackId) -> bool {
    let (Some(bus), Some(track)) = (s.bus(bus), s.track(folder)) else { return false };
    let shared = s.tracks.iter().any(|t| t.id != folder && t.kind == TrackKind::Folder && t.mixer.input == Route::Bus(bus.id));
    !shared || bus_named_after(&bus.name, &track.name)
}

/// Whether a bus called `bus` has its name from a folder called `folder`: `<folder> Bus`, or that with a number.
pub(super) fn bus_named_after(bus: &str, folder: &str) -> bool {
    let (bus, own) = (bus.to_ascii_lowercase(), format!("{} bus", folder.to_ascii_lowercase()));
    let number = |rest: &str| rest.strip_prefix(' ').is_some_and(|n| n.parse::<u64>().is_ok());
    bus.strip_prefix(&own).is_some_and(|rest| rest.is_empty() || number(rest))
}

fn rename(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track_param(e, "track.rename", p, "track")?.ok_or_else(|| bad("track.rename", "`track` required"))?;
    let name = str_param(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad("track.rename", "`name` required"))?;
    // Validate the stored name, including its existing 64-character limit.
    let name: String = name.chars().take(64).collect();
    let s = e.session();
    if s.tracks.iter().any(|x| x.name == name && x.id != t) {
        return Err(bad("track.rename", format!("a track named `{name}` already exists")));
    }
    let bus = owned_folder_bus(s, t).filter(|bus| bus_name_follows(s, *bus, t));
    let track = s.track(t).ok_or_else(|| bad("track.rename", "unknown track"))?;
    if track.name == name
        && bus.is_none_or(|id| {
            let expected = unique_folder_bus_name(s, &format!("{name} Bus"), Some(id));
            s.bus(id).is_none_or(|bus| bus.name == expected)
        })
    {
        return Ok(json!({"name": name}));
    }
    let s = e.session_mut();
    if let Some(track) = s.track_mut(t) {
        track.name.clone_from(&name);
    }
    if let Some(bus) = bus {
        let bus_name = unique_folder_bus_name(s, &format!("{name} Bus"), Some(bus));
        if let Some(bus) = s.busses.iter_mut().find(|candidate| candidate.id == bus) {
            bus.name = bus_name;
        }
    }
    Ok(json!({"name": name}))
}

fn comments(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track_param(e, "track.comments", p, "track")?.ok_or_else(|| bad("track.comments", "`track` required"))?;
    let c = comments_param("track.comments", p)?.unwrap_or_default().to_string();
    if let Some(tr) = e.session_mut().track_mut(t) {
        tr.comments = c;
    }
    Ok(json!({}))
}

fn color(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.color", p)?;
    let c = match (p.get("color"), p.get("swatch")) {
        (Some(_), Some(_)) => return Err(bad("track.color", "give `color` or `swatch`, not both")),
        // A Color Palette swatch, counted row by row; one past the last is refused rather than wrapped.
        (None, Some(v)) => v
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .and_then(soundcraft_model::palette_index_color)
            .ok_or_else(|| bad("track.color", "`swatch` must be a Color Palette index 0..68"))?,
        (Some(Value::Array(a)), None) if a.len() == 3 => {
            let v: Vec<u8> = a.iter().map(|x| x.as_u64().unwrap_or(0).min(255) as u8).collect();
            [v.first().copied().unwrap_or(0), v.get(1).copied().unwrap_or(0), v.get(2).copied().unwrap_or(0)]
        }
        // Each track's own automatic colour, the one a new track gets in its place.
        (Some(Value::String(d)), None) if d == "default" => {
            let s = e.session_mut();
            let mut colors = Vec::new();
            for t in &tracks {
                let color = default_track_color(s, *t);
                if let Some(tr) = s.track_mut(*t) {
                    tr.color = color;
                    colors.push(color);
                }
            }
            return Ok(json!({"colors": colors}));
        }
        // A number keeps its meaning from before the Color Palette: one of the 16 automatic track colours.
        (Some(v), None) if v.is_u64() => {
            soundcraft_model::TRACK_COLORS.get(v.as_u64().unwrap_or(0) as usize % 16).copied().unwrap_or([128, 128, 128])
        }
        _ => return Err(bad("track.color", "`color` must be [r,g,b], a track colour index or \"default\", or give `swatch`")),
    };
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            tr.color = c;
        }
    }
    Ok(json!({"color": c}))
}

/// The automatic colour of `track`: the one a new track gets when it is added where `track` stands, counting the
/// tracks before it other than Master. Master's is the grey `Session::add_track` gives it.
fn default_track_color(s: &Session, track: TrackId) -> [u8; 3] {
    if s.track(track).is_some_and(|t| t.kind == TrackKind::Master) {
        return [140, 140, 140];
    }
    let before = s.tracks.iter().take_while(|t| t.id != track).filter(|t| t.kind != TrackKind::Master).count();
    soundcraft_model::TRACK_COLORS.get(before % soundcraft_model::TRACK_COLORS.len()).copied().unwrap_or([128, 128, 128])
}

fn height(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.height", p)?;
    let fit = p.get("fit").and_then(Value::as_bool).unwrap_or(false);
    let h = match (fit, p.get("height").and_then(Value::as_f64)) {
        (true, Some(points)) if points.is_finite() => TrackHeight::Fit(points.clamp(16.0, f64::from(u16::MAX)).round() as u16),
        (true, _) => return Err(bad("track.height", "fit requires a finite height in points")),
        (false, Some(points)) => TrackHeight::from_points(points as f32),
        (false, None) => str_param(p, "height").and_then(TrackHeight::from_id).ok_or_else(|| bad("track.height", "unknown height"))?,
    };
    e.zoom_fit.release(&tracks);
    // Ending a fit alone is a view change: no undo step when no stored height changes.
    let changed: Vec<_> = tracks.iter().copied().filter(|t| e.session().track(*t).is_some_and(|tr| tr.height != h)).collect();
    if changed.is_empty() {
        e.revision = e.revision.wrapping_add(1);
    } else {
        let s = e.session_mut();
        for t in &changed {
            if let Some(tr) = s.track_mut(*t) {
                tr.height = h;
            }
        }
    }
    Ok(json!({"height": h}))
}

fn height_step(e: &mut Engine, p: &Value, taller: bool) -> Result<Value> {
    let tracks = tracks_required(e, if taller { "track.height_up" } else { "track.height_down" }, p)?;
    let mut steps = Vec::new();
    // Step from the height the track is shown at, so a fitted track steps from its fit.
    for tr in tracks.iter().filter_map(|t| e.session().track(*t)) {
        let shown = e.shown_height(tr);
        let h = shown.step(taller);
        if h != shown {
            steps.push((tr.id, h));
        }
    }
    e.zoom_fit.release(&steps.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    e.revision = e.revision.wrapping_add(1);
    let shown_changed = steps.len();
    // Ending a fit alone is a view change: only stored heights that change make an undo step.
    steps.retain(|(t, h)| e.session().track(*t).is_some_and(|tr| tr.height != *h));
    if !steps.is_empty() {
        let s = e.session_mut();
        for (t, h) in &steps {
            if let Some(tr) = s.track_mut(*t) {
                tr.height = *h;
            }
        }
    }
    Ok(json!({"changed": shown_changed}))
}

fn view(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut tracks = tracks_required(e, "track.view", p)?;
    let v = str_param(p, "view").ok_or_else(|| bad("track.view", "`view` required"))?.to_string();
    let ok = matches!(v.as_str(), "waveform" | "blocks" | "notes" | "regions" | "clip_gain" | "playlists")
        || soundcraft_model::parse_auto_param(&v).is_some();
    if !ok {
        return Err(bad("track.view", format!("unknown view `{v}`")));
    }
    // A basic folder has no audio path, so no automation lane to show or edit.
    if soundcraft_model::parse_auto_param(&v).is_some() {
        let all = tracks.len();
        tracks.retain(|t| e.session().track(*t).is_none_or(|tr| tr.kind != TrackKind::BasicFolder));
        if tracks.is_empty() && all > 0 {
            return Err(bad("track.view", "a Basic Folder Track has no audio path to automate"));
        }
    }
    let views = tracks
        .iter()
        .map(|t| {
            let tr = e.session().track(*t).ok_or_else(|| bad("track.view", "no track"))?;
            let stored = super::mix::stored_view(tr, &v, "track.view")?;
            if let Some(param) = soundcraft_model::parse_auto_param(&stored) {
                validate_automation_target(e, "track.view", &[*t], &param)?;
            }
            Ok((*t, stored))
        })
        .collect::<Result<Vec<_>>>()?;
    let s = e.session_mut();
    for (t, view) in views {
        if let Some(tr) = s.track_mut(t) {
            tr.view = view;
        }
    }
    Ok(json!({"view": v}))
}

/// Move a track with its whole folder block (itself and every descendant). `to` counts in the track
/// list with that block taken out, so it can never land inside the block. The block takes the
/// folder of the track it lands before (the top level at the end): dropping before a folder's
/// member makes it a member, before a top-level track takes it out. `folder` (a folder track, or
/// `null` for the top level) chooses the folder instead; `to` then moves to the nearest place in
/// that folder that splits no other folder. Outputs follow the new folder the way
/// `track.move_to_folder` and `track.remove_from_folder` route them.
fn move_track(e: &mut Engine, p: &Value) -> Result<Value> {
    // `tracks` moves several at once; `track` one. Never the selection: a drag names what it moves.
    let picked = if let Some(tracks) = p.get("tracks") {
        if !tracks.is_array() {
            return Err(bad("track.move", "`tracks` must be a list of track ids or names"));
        }
        tracks_required(e, "track.move", p)?
    } else {
        vec![track_param(e, "track.move", p, "track")?.ok_or_else(|| bad("track.move", "`track` or `tracks` required"))?]
    };
    // Saturated, so a huge `to` stays "past the end" where `usize` is 32 bits instead of wrapping to the start.
    let to = usize::try_from(i64_or(p, "to", 0).max(0)).unwrap_or(usize::MAX);
    let chosen = match p.get("folder") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(_) => Some(Some(track_param(e, "track.move", p, "folder")?.ok_or_else(|| bad("track.move", "`folder` required"))?)),
    };
    let s = e.session();
    // Plan on track ids, on the order the folder rule gives, so a session that breaks it is mended too.
    let order = crate::folders::folder_order(s);
    let moved = crate::folders::moved_with(s, &order, &picked);
    let carried: std::collections::HashSet<TrackId> = moved.iter().copied().collect();
    let parents = crate::folders::parent_links(s);
    let parent = |id: TrackId| parents.get(&id).copied();
    // The moved tracks whose folder can change: those not carried inside another moved block.
    let heads: Vec<TrackId> = moved.iter().filter(|id| !parent(**id).is_some_and(|f| carried.contains(&f))).copied().collect();
    let rest: Vec<TrackId> = order.iter().filter(|id| !carried.contains(id)).copied().collect();
    let (at, folder) = match chosen {
        None => {
            let at = to.min(rest.len());
            // In a folder cycle the row below can sit in a moved track's folder; the move then goes to the top level
            // rather than make a track its own folder, as an explicit `folder` naming a moved track is refused.
            (at, rest.get(at).and_then(|next| parent(*next)).filter(|f| !carried.contains(f)))
        }
        Some(folder) => {
            if let Some(f) = folder
                && (!s.track(f).is_some_and(Track::is_folder) || carried.contains(&f))
            {
                return Err(bad("track.move", "`folder` must be a folder track outside the moved tracks' own blocks"));
            }
            // The places that keep every block whole: before each of the folder's own tracks, or after its last.
            let (first, last) = match folder {
                Some(f) => {
                    let start = rest.iter().position(|id| *id == f).map_or(0, |i| i + 1);
                    (start, start + crate::folders::block_len(&parents, f, rest.get(start..).unwrap_or_default()))
                }
                None => (0, rest.len()),
            };
            let at = (first..=last)
                .filter(|q| *q == last || rest.get(*q).is_some_and(|next| parent(*next) == folder))
                .min_by_key(|q| q.abs_diff(to))
                .unwrap_or(last);
            (at, folder)
        }
    };
    let mut new_order = rest;
    new_order.splice(at..at, moved.iter().copied());
    let changes: Vec<(TrackId, Option<TrackId>)> = heads.iter().map(|h| (*h, parent(*h))).filter(|(_, old)| *old != folder).collect();
    if s.tracks.iter().map(|track| track.id).eq(new_order.iter().copied()) && changes.is_empty() {
        return Ok(json!({"moved": false, "index": at, "folder": folder.map(|f| f.0)}));
    }
    let new_bus = folder.and_then(|f| folder_bus(s, f));
    // Each changed head's old bus, looking each old folder up once: a large selection leaving a few folders, or
    // entering one, costs one pass over the tracks below rather than a search of the list per head.
    let mut buses: std::collections::HashMap<TrackId, Option<Route>> = std::collections::HashMap::new();
    let changes: std::collections::HashMap<TrackId, Option<Route>> =
        changes.into_iter().map(|(h, old)| (h, old.and_then(|f| buses.entry(f).or_insert_with(|| folder_bus(s, f)).clone()))).collect();
    let rerouted: std::collections::HashMap<TrackId, Option<Route>> =
        changes.iter().flat_map(|(head, old)| summed_with(s, *head).into_iter().map(move |id| (id, old.clone()))).collect();
    let s = e.session_mut();
    crate::folders::apply_order(s, &new_order);
    for moved in &mut s.tracks {
        if changes.contains_key(&moved.id) {
            moved.folder = folder;
        }
        if let Some(old_bus) = rerouted.get(&moved.id) {
            follow_folder_bus(moved, old_bus.as_ref(), new_bus.as_ref());
        }
    }
    // A move that breaks a folder cycle can leave a folder before its new parent: put the order right here, so the
    // index reported is where the first moved track ends up.
    crate::folders::normalize_folder_order(s);
    let index = moved.first().and_then(|first| s.tracks.iter().position(|t| t.id == *first)).unwrap_or(at);
    Ok(json!({"moved": true, "index": index, "folder": folder.map(|f| f.0)}))
}

/// Whether `track.commit` would play one of the tracks through a hosted plugin.
pub(crate) fn commit_runs_hosted_plugins(e: &Engine, p: &Value) -> bool {
    tracks_required(e, "track.commit", p).is_ok_and(|tracks| tracks.iter().filter_map(|t| e.session().track(*t)).any(has_hosted_plugins))
}

pub(crate) fn has_hosted_plugins(t: &Track) -> bool {
    t.mixer.inserts.iter().flatten().chain(&t.instrument).any(|i| soundcraft_mix::is_third_party(&i.plugin))
}

fn commit(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.commit", p)?;
    let all = tracks.len().max(1) as f32;
    let (mut out, mut held) = (Vec::new(), std::collections::BTreeSet::new());
    let (mut failed, mut late, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    let mut committed = Vec::new();
    for (i, t) in tracks.into_iter().enumerate() {
        // Asked first: committing leaves the track inactive.
        let without = e.switched_off_on(t);
        if let Some(id) = part(i as f32 / all, (i + 1) as f32 / all, || crate::io::commit_track(e, t, &mut failed, &mut late, &mut missing))? {
            out.push(id);
            committed.push(t);
            held.extend(without.into_iter().map(|(name, _)| name));
        }
    }
    let mut reply = json!({"tracks": out});
    crate::io::report_failed_plugins(&mut reply, &failed);
    crate::io::report_late_tracks(&mut reply, &late);
    crate::io::report_missing_plugins(&mut reply, &missing);
    crate::io::name_left_out(&mut reply, &held);
    // The new track has the main output only.
    let silent: Vec<&str> = (e.session().tracks.iter())
        .filter(|t| !t.inactive && matches!(&t.mixer.input, Route::Instrument { track, .. } if committed.contains(track)))
        .map(|t| t.name.as_str())
        .collect();
    if !silent.is_empty() {
        crate::io::add_warning(
            &mut reply,
            format!("the instrument no longer plays into {}: record or bounce them first to keep that sound", silent.join(", ")),
        );
        reply["silent_inputs"] = json!(silent);
    }
    Ok(reply)
}

fn bypass_inserts(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.bypass_inserts", p)?;
    let s = e.session_mut();
    let target = p
        .get("bypass")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(|tr| tr.mixer.inserts.iter().flatten().all(|i| i.bypass))));
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            for i in tr.mixer.inserts.iter_mut().flatten() {
                i.bypass = target;
            }
        }
    }
    Ok(json!({"bypass": target}))
}

fn create_click(e: &mut Engine, _: &Value) -> Result<Value> {
    let s = e.session_mut();
    let id = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Click"));
    if let Some(t) = s.track_mut(id) {
        t.comments = "click".into();
    }
    s.edit.click = true;
    Ok(json!({"track": id}))
}

fn new_playlist(e: &mut Engine, p: &Value, dup: bool) -> Result<Value> {
    let tracks = tracks_required(e, "track.playlist_new", p)?;
    let name = str_param(p, "name").map(str::to_string);
    let s = e.session_mut();
    for t in &tracks {
        let mut clips = Vec::new();
        if dup && let Some(tr) = s.track(*t) {
            clips = tr.clips().to_vec();
        }
        crate::edit::renew_ids(s, &mut clips);
        if let Some(tr) = s.track_mut(*t) {
            let n = name.clone().unwrap_or_else(|| new_playlist_name(tr));
            tr.playlists.push(Playlist { name: n, clips });
            let last = tr.playlists.len() - 1;
            activate_playlist(s, *t, last);
        }
    }
    Ok(json!({"tracks": tracks}))
}

fn delete_unused_playlists(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.playlist_delete_unused";
    let mut doomed: Vec<(TrackId, usize)> = Vec::new();
    match p.get("playlists") {
        None => {
            for t in tracks_required(e, CMD, p)? {
                if let Some(tr) = e.session().track(t) {
                    doomed.extend((0..tr.playlists.len()).filter(|i| *i != tr.active_playlist).map(|i| (t, i)));
                }
            }
        }
        Some(list) => {
            for item in list.as_array().ok_or_else(|| bad(CMD, "`playlists` must be a list of {track, index}"))? {
                let t = track_param(e, CMD, item, "track")?.ok_or_else(|| bad(CMD, "each of `playlists` needs a `track`"))?;
                let index = item.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());
                let index = index.ok_or_else(|| bad(CMD, "each of `playlists` needs an `index`"))?;
                let tr = e.session().track(t).ok_or_else(|| bad(CMD, "no track"))?;
                let name =
                    tr.playlists.get(index).map(|p| p.name.as_str()).ok_or_else(|| bad(CMD, format!("{} has no playlist {index}", tr.name)))?;
                if item.get("name").is_some_and(|n| n.as_str() != Some(name)) {
                    return Err(bad(CMD, format!("playlist {index} of {} is now \"{name}\"; nothing was deleted", tr.name)));
                }
                if index == tr.active_playlist {
                    return Err(bad(CMD, format!("\"{name}\" is the playlist {} plays; nothing was deleted", tr.name)));
                }
                doomed.push((t, index));
            }
        }
    }
    // From the last playlist of a track down, so an index stays right until its turn.
    doomed.sort_unstable_by_key(|(t, i)| (t.0, std::cmp::Reverse(*i)));
    doomed.dedup();
    if !doomed.is_empty() {
        // A take held off the timeline follows its playlist to its new place, or is left out.
        for of_track in doomed.chunk_by(|a, b| a.0 == b.0) {
            if let Some(&(t, _)) = of_track.first() {
                let gone: Vec<usize> = of_track.iter().map(|(_, i)| *i).collect();
                e.locked_takes.playlists_deleted(t, &gone);
            }
        }
        let s = e.session_mut();
        let mut clips: Vec<ClipId> = Vec::new();
        for (t, i) in &doomed {
            if let Some(tr) = s.track_mut(*t).filter(|tr| *i < tr.playlists.len()) {
                clips.extend(tr.playlists.remove(*i).clips.iter().map(|c| c.id));
                if *i < tr.active_playlist {
                    tr.active_playlist -= 1;
                }
                // The target and the recent playlist are kept as indices too.
                for key in ["target", "recent"].map(|k| format!("playlist.{k}.{}", t.0)) {
                    match s.edit.values.get_mut(&key) {
                        Some(v) if *v == *i as f64 => _ = s.edit.values.remove(&key),
                        Some(v) if *v > *i as f64 => *v -= 1.0,
                        _ => {}
                    }
                }
            }
        }
        crate::edit::forget_performances(s, &clips);
    }
    Ok(json!({"deleted": doomed.len()}))
}

fn select_playlist(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "track.playlist_select", p)?;
    let idx = p.get("index").and_then(Value::as_u64).map(|i| i as usize);
    let name = str_param(p, "name").map(str::to_string);
    let s = e.session_mut();
    for t in &tracks {
        if let Some(tr) = s.track(*t) {
            let i = idx.or_else(|| name.as_ref().and_then(|n| tr.playlists.iter().position(|p| &p.name == n)));
            let i = i.filter(|i| *i < tr.playlists.len()).ok_or_else(|| bad("track.playlist_select", "no such playlist"))?;
            activate_playlist(s, *t, i);
        }
    }
    Ok(json!({}))
}

/// Words a route name reads as "no route", compared ignoring ASCII case.
const NO_ROUTE_WORDS: [&str; 3] = ["none", "no input", "no output"];
/// Words a route name reads as the main output, compared ignoring ASCII case.
const MAIN_ROUTE_WORDS: [&str; 3] = ["main", "out 1-2", "master"];

/// The built-in route `parse_route` reads the non-empty name `v` as, if any. It reads these
/// before it looks up a bus or output by name, so a bus or output with such a name could
/// never be picked by it.
pub(crate) fn built_in_route(v: &str) -> Option<Route> {
    if NO_ROUTE_WORDS.iter().any(|w| w.eq_ignore_ascii_case(v)) {
        Some(Route::None)
    } else if MAIN_ROUTE_WORDS.iter().any(|w| w.eq_ignore_ascii_case(v)) {
        Some(Route::Main)
    } else {
        None
    }
}

/// The route to the output path `name`: the main path (by its name, `main` or `Out 1-2`) or an
/// output path in I/O Setup; `None` otherwise. Only the paths I/O Setup holds can be chosen.
pub(crate) fn output_path_route(s: &soundcraft_model::Session, name: &str) -> Option<Route> {
    let name = name.trim();
    if parse_route(s, name) == Route::Main {
        return Some(Route::Main);
    }
    let (index, path) = s.outputs.iter().enumerate().find(|(_, path)| path.name.eq_ignore_ascii_case(name))?;
    Some(if index == 0 { Route::Main } else { Route::Hardware(path.name.clone()) })
}

/// Whether the name `v` is one the input menus and the MIDI input selector submit for a hardware input ("In 3",
/// "In 1-2"), an instrument's output ("inst:…") or a MIDI device and channel ("MIDI:…"). `track.input` takes a bus of that name before the hardware path,
/// and the MIDI reader takes any bus there for every device and channel, so a bus must not get such a name on its own.
/// Busses are found by name ignoring ASCII case, so the prefixes are compared the same way.
pub(crate) fn reads_as_hardware_selector(v: &str) -> bool {
    ["in ", "MIDI:", "inst:"].iter().any(|prefix| v.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)))
}

/// The error for a bus or output name `parse_route` reads as a built-in route.
pub(crate) fn built_in_route_name_error(cmd: &str, name: &str) -> crate::EngineError {
    bad(cmd, format!("`{name}` is reserved for a built-in route; choose another name"))
}

pub(crate) fn parse_route(s: &soundcraft_model::Session, v: &str) -> Route {
    if v.is_empty() {
        return Route::None;
    }
    if let Some(rest) = instrument_output(v) {
        return instrument_route(s, rest);
    }
    built_in_route(v).unwrap_or_else(|| s.bus_by_name(v).map_or_else(|| Route::Hardware(v.to_string()), |b| Route::Bus(b.id)))
}

/// What follows `inst:`, in any case: a bus of such a name could not be told from an instrument's output.
fn instrument_output(v: &str) -> Option<&str> {
    v.get(..5).filter(|prefix| prefix.eq_ignore_ascii_case("inst:")).and_then(|_| v.get(5..))
}

/// The route for `<track name or id>:<output bus>`: a multi-out instrument's auxiliary output
/// picked as an input (soundcraft#1549). [`Route::None`] when it names no track that plays an instrument, or no bus.
fn instrument_route(s: &soundcraft_model::Session, v: &str) -> Route {
    let Some((name, bus)) = v.rsplit_once(':') else { return Route::None };
    let track = name.parse::<u64>().ok().map(TrackId).filter(|id| s.track(*id).is_some()).or_else(|| s.track_by_name(name).map(|t| t.id));
    let track = track.filter(|id| s.track(*id).is_some_and(|t| t.kind.is_midi()));
    match (track, bus.parse::<u8>()) {
        (Some(track), Ok(bus)) => Route::Instrument { track, bus },
        _ => Route::None,
    }
}

/// Refuses the input `r` when it is an audio input or a bus and one of `tracks` is a MIDI or
/// instrument track. The input route of such a track is its choice of MIDI device and channel
/// ([`soundcraft_model::MidiInput`]) and any other route there means every device and channel, so
/// the choice would be lost and no audio would come in.
fn midi_tracks_take_midi_inputs(s: &soundcraft_model::Session, tracks: &[TrackId], r: &Route) -> Result<()> {
    if *r == Route::None || matches!(r, Route::Hardware(name) if name.starts_with("MIDI:")) {
        return Ok(());
    }
    match tracks.iter().filter_map(|t| s.track(*t)).find(|t| t.kind.is_midi()) {
        Some(t) => Err(bad(
            "track.input",
            format!("{}: the input of a MIDI or instrument track is a MIDI device and channel (MIDI:<channel>:<device>)", t.name),
        )),
        None => Ok(()),
    }
}

fn decimal(text: &str) -> Option<usize> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = text.parse::<usize>().ok()?;
    (n.to_string() == text).then_some(n)
}

/// Whether `name` is a numbered hardware input channel or contiguous channel range ("In 1",
/// "In 1-2", …). There is no upper bound: the picker lists the first
/// [`NUMBERED_INPUT_COUNT`](crate::no_input::NUMBERED_INPUT_COUNT), but an interface can have more
/// inputs and `plan_takes` records whichever channel the route names.
fn numbered_input(name: &str) -> bool {
    // The prefix is case-sensitive: `plan_takes` and the input monitor read the channel number
    // after exactly "In ", so another spelling would silently take channel 1.
    let Some(rest) = name.strip_prefix("In ") else { return false };
    let (first, last) = match rest.split_once('-') {
        Some((first, last)) if !last.contains('-') => (first, last),
        Some(_) => return false,
        None => (rest, rest),
    };
    let (Some(first), Some(last)) = (decimal(first), decimal(last)) else { return false };
    first >= 1 && first <= last
}

/// A route the MIDI input selector can express. Device names are runtime port names rather than
/// session objects, so validation fixes the selector's channel and wildcard shape; the device
/// part itself only has to be present (`*` or a name, which may contain further colons).
fn midi_input(name: &str) -> bool {
    let Some((channel, device)) = name.strip_prefix("MIDI:").and_then(|rest| rest.split_once(':')) else { return false };
    !device.is_empty() && (channel == "*" || decimal(channel).is_some_and(|c| (1..=16).contains(&c)))
}

fn known_hardware_route(s: &soundcraft_model::Session, name: &str, input: bool) -> bool {
    if input { numbered_input(name) || midi_input(name) } else { s.outputs.iter().any(|o| o.name.eq_ignore_ascii_case(name)) }
}

fn route(e: &mut Engine, p: &Value, input: bool) -> Result<Value> {
    let key = if input { "input" } else { "output" };
    let id = if input { "track.input" } else { "track.output" };
    let tracks = tracks_required(e, "track.route", p)?;
    // An audio track being recorded keeps its input to the end of the pass (as Undo and Redo do).
    let records_audio = |t: &TrackId| e.session().track(*t).is_some_and(|tr| crate::keeps_input_in_pass(tr, e.safe_takes()));
    if input && e.transport.recording && tracks.iter().any(records_audio) {
        return Err(crate::EngineError::Disabled("track.input".into(), "can't change an input while recording".into()));
    }
    let v = str_param(p, key).ok_or_else(|| bad("track.route", format!("`{key}` required")))?.to_string();
    let create_bus = bool_or(p, "create_bus", false);
    let cascade = crate::cmd::flag_param(p, id, "cascade")?;
    // `hardware` says the name is a hardware input, so a bus of the same name does not take it.
    let hardware = input && bool_or(p, "hardware", false) && !v.is_empty() && built_in_route(&v).is_none();
    // Validate against the shared session first: taking `session_mut` copies the document, which
    // would end an active undo-merge gesture even when the route is then refused.
    let mut r = if hardware { Route::Hardware(v.clone()) } else { parse_route(e.session(), &v) };
    if input {
        midi_tracks_take_midi_inputs(e.session(), &tracks, &r)?;
    }
    if !hardware && instrument_output(&v).is_some() && !matches!(r, Route::Instrument { .. }) {
        return Err(bad("track.route", format!("`{v}` is not an instrument output (inst:<track>:<bus>)")));
    }
    // An instrument's output bus is only ever an input (it can feed an aux, folder or an
    // audio track that monitors or records it): it is never an output or send target.
    if matches!(r, Route::Instrument { .. }) && !input {
        return Err(bad("track.route", "an instrument output can only be a track input"));
    }
    let s = e.session();
    if !input
        && matches!(r, Route::Hardware(_) | Route::Bus(_))
        && (!create_bus || !matches!(r, Route::Bus(_)))
        && let Some((index, path)) = s.outputs.iter().enumerate().find(|(_, path)| path.name.eq_ignore_ascii_case(&v))
    {
        // The path's configured spelling is stored, so renaming the path still finds the track.
        r = if index == 0 { Route::Main } else { Route::Hardware(path.name.clone()) };
    }
    if cascade {
        // Checked before anything changes: a bus or "none" has no next channel.
        let first = match &r {
            Route::Hardware(name) if input => crate::no_input::first_input_channel(name),
            _ => None,
        };
        let mut next = first.ok_or_else(|| {
            bad(id, "`cascade` needs a hardware input such as `In 3`: the first track gets it, each next track the channels after it")
        })?;
        if next > crate::no_input::MAX_HARDWARE_INPUT {
            return Err(bad("track.input", format!("`cascade` can start at `In {}` at most, not `In {next}`", crate::no_input::MAX_HARDWARE_INPUT)));
        }
        let s = e.session_mut();
        let mut assigned = Vec::new();
        for t in &tracks {
            if let Some(tr) = s.track_mut(*t) {
                let channels = tr.channels().max(1);
                tr.mixer.input = Route::Hardware(crate::no_input::input_name(next, channels));
                assigned.push(json!({"track": t.0, "input": tr.mixer.input}));
                next = next.saturating_add(channels);
            }
        }
        let first = assigned.first().map(|t| t["input"].clone());
        return Ok(json!({"input": first, "tracks": assigned}));
    }
    let mut new_bus = None;
    if let Route::Hardware(name) = &r {
        // Only a route the session exposes may be assigned: a numbered input or MIDI selector
        // input for inputs, an I/O-setup output path for outputs. Anything else is either an
        // explicitly requested new bus or an error; it is never stored as a dangling route.
        if !known_hardware_route(s, name, input) {
            // `hardware` names an input, never a bus; a name that reads as a hardware input or MIDI
            // selector (`in 9x`, `MIDI:99:*`) must not become a bus that would shadow one.
            if !create_bus || hardware || name.to_ascii_lowercase().starts_with("in ") || name.starts_with("MIDI:") {
                return Err(bad(id, format!("no {} or bus named \"{name}\"", if input { "input" } else { "output path" })));
            }
            // An input cannot come from an output path, and no bus takes an output path's name.
            if s.outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name)) {
                return Err(bad(id, format!("`{name}` is an output path, not an input or a bus")));
            }
            new_bus = Some(name.clone());
        }
    }
    let mut created_bus = None;
    let s = e.session_mut();
    if let Some(name) = new_bus {
        let fmt = tracks
            .first()
            .and_then(|t| s.track(*t))
            .map_or(ChannelFormat::Stereo, |t| if t.kind == TrackKind::Aux { t.format } else { ChannelFormat::Stereo });
        r = Route::Bus(s.add_bus(&name, fmt));
        created_bus = Some(name);
    }
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            if input {
                tr.mixer.input = r.clone();
            } else {
                tr.mixer.output = r.clone();
            }
        }
    }
    let mut out = json!({key: r});
    if let Some(n) = created_bus {
        out["created_bus"] = json!(n);
    }
    Ok(out)
}

/// Longest MIDI output port label `track.midi_output` accepts.
const MAX_MIDI_PORT_CHARS: usize = 256;

/// Where MIDI and instrument tracks play their clips outside SoundCraft: one port and one
/// channel (`MidiOutput`), or none. Every value is checked; a bad one changes nothing.
fn midi_output(e: &mut Engine, p: &Value) -> Result<Value> {
    use soundcraft_model::MidiOutput;
    let id = "track.midi_output";
    let tracks = tracks_required(e, id, p)?;
    let value = p.get("output").ok_or_else(|| bad(id, "`output` required: MIDI:<channel 1-16>:<device> or none"))?;
    let value = value.as_str().ok_or_else(|| bad(id, format!("`output` must be a string, not {value}")))?;
    let output = if value == "none" {
        None
    } else {
        let text = value.strip_prefix("MIDI:").ok_or_else(|| bad(id, format!("`{value}` is not MIDI:<channel 1-16>:<device> or none")))?;
        let output = MidiOutput::parse(text).map_err(|e| bad(id, e))?;
        if output.device.chars().count() > MAX_MIDI_PORT_CHARS {
            return Err(bad(id, format!("the MIDI output device name is longer than {MAX_MIDI_PORT_CHARS} characters")));
        }
        Some(output)
    };
    let s = e.session_mut();
    for t in &tracks {
        let track = s.track(*t).ok_or_else(|| bad(id, format!("no track {}", t.0)))?;
        if !track.kind.is_midi() {
            return Err(bad(id, format!("{} is not a MIDI or instrument track", track.name)));
        }
    }
    for t in &tracks {
        MidiOutput::store(&mut s.edit, *t, output);
    }
    let outputs: Vec<Value> =
        tracks.iter().map(|t| json!({"track": t, "output": MidiOutput::of(&s.edit, *t).map_or_else(|| "none".to_string(), |o| o.route())})).collect();
    Ok(json!({"outputs": outputs}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1859: a typo or any name that is not `none`/`main`, a bus or a known input/output path is
    /// refused, and nothing changes — no route, no bus, no undo step.
    #[test]
    fn an_unknown_route_name_is_refused_and_nothing_changes() {
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Gtr", "kind": "audio", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
        let depth = e.undo_history().len();
        let before = {
            let t = e.session().track(soundcraft_model::TrackId(id)).unwrap();
            (t.mixer.input.clone(), t.mixer.output.clone())
        };
        for (cmd, key, name) in [
            ("track.output", "output", "Mian"),
            ("track.input", "input", "Inn 3"),
            ("track.input", "input", "in 9"),
            ("track.input", "input", "In 0"),
            ("track.input", "input", "In 3-2"),
            ("track.input", "input", "MIDI:99:*"),
            ("track.input", "input", "Mic 1"),
            ("track.output", "output", "Out 3-4"),
        ] {
            let err = e.execute(cmd, &json!({"tracks": [id], key: name, "create_bus": false})).unwrap_err();
            assert!(err.to_string().contains(name), "{cmd} {name}: {err}");
            assert!(e.session().busses.is_empty(), "{name}: no bus was made");
            assert_eq!(e.undo_history().len(), depth, "{name}: no undo step was pushed");
        }
        let t = e.session().track(soundcraft_model::TrackId(id)).unwrap();
        assert_eq!((t.mixer.input.clone(), t.mixer.output.clone()), before, "the routes did not move");
    }

    /// A refused route leaves the document alone, so it does not end the gesture being merged.
    #[test]
    fn a_refused_route_keeps_the_active_undo_merge() {
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Gtr", "kind": "audio", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute_merged("track.input", &json!({"tracks": [id], "input": "In 2"}), "route-gesture").unwrap();
        assert_eq!(e.merge_key(), Some("route-gesture"));
        let depth = e.undo_history().len();
        e.execute("track.output", &json!({"tracks": [id], "output": "Mian"})).unwrap_err();
        assert_eq!(e.merge_key(), Some("route-gesture"), "the gesture is still being merged");
        assert_eq!(e.undo_history().len(), depth);
    }

    /// #1859: `create_bus: true` is the explicit opt-in — it makes the bus and the result says so;
    /// known names (existing bus, In N, an I/O-setup output path) never make one.
    #[test]
    fn create_bus_is_opt_in_and_known_names_never_make_one() {
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Gtr", "kind": "audio", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.session_mut().outputs.push(soundcraft_model::OutputPath { name: "ADAT 3-4".into(), first_channel: 2, format: ChannelFormat::Stereo });
        let r = e.execute("track.output", &json!({"tracks": [id], "output": "Mian", "create_bus": true})).unwrap();
        assert_eq!(r["created_bus"], json!("Mian"), "the result says a bus was made");
        assert_eq!(e.session().busses.len(), 1);
        // Now "Mian" exists, it routes without the flag.
        let r = e.execute("track.output", &json!({"tracks": [id], "output": "Mian"})).unwrap();
        assert!(r.get("created_bus").is_none_or(|v| v.is_null()), "no second bus is made");
        assert_eq!(e.session().busses.len(), 1);
        // An I/O-setup output path stays a hardware route; an In N input stays a hardware input.
        e.execute("track.output", &json!({"tracks": [id], "output": "ADAT 3-4"})).unwrap();
        e.execute("track.input", &json!({"tracks": [id], "input": "In 3"})).unwrap();
        e.execute("track.input", &json!({"tracks": [id], "input": "In 7-8"})).unwrap();
        let t = e.session().track(soundcraft_model::TrackId(id)).unwrap();
        assert_eq!((t.mixer.input.clone(), t.mixer.output.clone()), (Route::Hardware("In 7-8".into()), Route::Hardware("ADAT 3-4".into())));
        assert_eq!(e.session().busses.len(), 1, "no extra bus was made");
    }

    /// An output path typed in another case is stored under its configured name, so a rename of
    /// the path carries the track along.
    #[test]
    fn an_output_path_typed_in_another_case_is_stored_as_configured() {
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Gtr", "kind": "audio", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.session_mut().outputs.push(soundcraft_model::OutputPath { name: "ADAT 3-4".into(), first_channel: 2, format: ChannelFormat::Stereo });
        e.execute("track.output", &json!({"tracks": [id], "output": "adat 3-4"})).unwrap();
        let out = |e: &Engine| e.session().track(soundcraft_model::TrackId(id)).unwrap().mixer.output.clone();
        assert_eq!(out(&e), Route::Hardware("ADAT 3-4".into()));
        e.execute("setup.io", &json!({"action": "rename_output", "name": "ADAT 3-4", "new_name": "ADAT 5-6"})).unwrap();
        assert_eq!(out(&e), Route::Hardware("ADAT 5-6".into()));
    }

    #[test]
    fn midi_output_names_each_bad_value_and_survives_undo_duplicate_delete_and_save() {
        use soundcraft_model::{MidiOutput, TrackId};
        let mut e = Engine::default();
        let keys = e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
        let vox = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        // (output, what the error must name)
        for (output, named) in [
            (json!(null), "`output` required"),
            (json!(3), "must be a string"),
            (json!("MIDI:0:UM-ONE"), "`0`"),
            (json!("MIDI:17:UM-ONE"), "`17`"),
            (json!("MIDI:*:UM-ONE"), "`*`"),
            (json!("MIDI:1:"), "must name one port"),
            (json!("MIDI:1:*"), "must name one port"),
            (json!("UM-ONE"), "`UM-ONE`"),
            (json!(format!("MIDI:1:{}", "x".repeat(300))), "longer than"),
        ] {
            let mut p = json!({"tracks": [keys]});
            if !output.is_null() {
                p["output"] = output.clone();
            }
            let err = e.execute("track.midi_output", &p).unwrap_err().to_string();
            assert!(err.contains(named), "{output}: {err}");
        }
        let err = e.execute("track.midi_output", &json!({"tracks": [keys, vox], "output": "MIDI:1:UM-ONE"})).unwrap_err().to_string();
        assert!(err.contains("Vox"), "{err}");
        assert!(MidiOutput::all(&e.session().edit).next().is_none(), "a rejected call changes nothing");
        let done = e.execute("track.midi_output", &json!({"tracks": [keys], "output": "MIDI:10:UM-ONE"})).unwrap();
        assert_eq!(done["outputs"][0]["output"], "MIDI:10:UM-ONE");
        let routed = |e: &Engine, t: u64| MidiOutput::of(&e.session().edit, TrackId(t)).map(|o| o.route());
        assert!(e.undo());
        assert_eq!(routed(&e, keys), None);
        assert!(e.redo());
        assert_eq!(routed(&e, keys).as_deref(), Some("MIDI:10:UM-ONE"));
        let copy = e.execute("track.duplicate", &json!({"tracks": [keys]})).unwrap()["tracks"][0].as_u64().unwrap();
        assert_eq!(routed(&e, copy), routed(&e, keys), "a duplicate plays to the same output");
        let reloaded = Session::from_json(&e.session().to_json().unwrap()).unwrap();
        assert_eq!(MidiOutput::of(&reloaded.edit, TrackId(keys)).map(|o| o.route()).as_deref(), Some("MIDI:10:UM-ONE"));
        e.execute("track.delete", &json!({"tracks": [copy]})).unwrap();
        assert_eq!(routed(&e, copy), None, "a deleted track leaves no output behind");
        e.execute("track.midi_output", &json!({"tracks": [keys], "output": "none"})).unwrap();
        assert_eq!(routed(&e, keys), None);
    }

    #[test]
    fn a_midi_input_is_kept_as_typed_and_never_becomes_a_bus() {
        use soundcraft_model::MidiInput;
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        fn set(e: &mut Engine, id: u64, input: &str) -> Route {
            e.execute("track.input", &json!({"tracks": [id], "input": input})).unwrap();
            assert_eq!(e.session().busses.len(), 0, "{input}: no bus is made for a MIDI input");
            e.session().track(soundcraft_model::TrackId(id)).unwrap().mixer.input.clone()
        }
        // (what is typed, the device and channel the track listens to)
        let cases: [(&str, Option<&str>, Option<u8>); 5] = [
            ("MIDI:*:*", None, None),
            ("MIDI:1:*", None, Some(0)),
            ("MIDI:16:Pad", Some("Pad"), Some(15)),
            ("MIDI:*:Keys", Some("Keys"), None),
            // A device name may hold colons (ALSA names do): only the first one after the channel splits.
            ("MIDI:3:Launchkey MK3:MIDI 1", Some("Launchkey MK3:MIDI 1"), Some(2)),
        ];
        for (typed, device, channel) in cases {
            let route = set(&mut e, id, typed);
            assert_eq!(route, Route::Hardware(typed.to_string()), "kept as typed");
            assert_eq!(MidiInput::of(&route), MidiInput { device, channel }, "{typed}");
        }
        // A malformed MIDI route, an empty device or a channel outside 1-16 is not a silent
        // "all MIDI" choice: the command refuses it and leaves the track where it was.
        for typed in ["MIDI:5:", "MIDI:*:", "MIDI:0:Pad", "MIDI:17:Pad", "MIDI:-1:Pad", "MIDI:abc:Pad", "MIDI:7"] {
            let before = set(&mut e, id, "MIDI:2:*");
            let err = e.execute("track.input", &json!({"tracks": [id], "input": typed})).unwrap_err();
            assert!(err.to_string().contains(typed), "{typed}: {err}");
            assert_eq!(e.session().track(soundcraft_model::TrackId(id)).unwrap().mixer.input, before, "{typed}");
            assert_eq!(e.session().busses.len(), 0, "{typed}: no bus is made");
        }
        // The route a choice is stored as reads back as the same choice.
        let stored = MidiInput { device: Some("Launchkey MK3:MIDI 1"), channel: Some(9) }.route();
        let Route::Hardware(text) = &stored else { panic!("not a hardware route") };
        assert_eq!(MidiInput::of(&set(&mut e, id, text)), MidiInput { device: Some("Launchkey MK3:MIDI 1"), channel: Some(9) });
        // "none" takes the choice away: all devices, all channels.
        assert_eq!(MidiInput::of(&set(&mut e, id, "none")), MidiInput::default());
    }

    #[test]
    fn output_commands_preserve_main_and_validate_named_paths() {
        let mut e = crate::demo::demo_engine();
        let main = e.session().outputs[0].name.clone();
        let step = |e: &mut Engine, args| e.execute("setup.io", &args);
        assert!(step(&mut e, json!({"action":"delete_output","name":main})).is_err());
        assert!(step(&mut e, json!({"action":"create_output","name":"Master"})).is_err());
        assert!(step(&mut e, json!({"action":"create_output","name":"Cue","first_channel":1023})).is_err());
        step(&mut e, json!({"action":"create_output","name":"Cue","format":"mono"})).unwrap();
        step(&mut e, json!({"action":"set_output","name":"Cue","first_channel":7})).unwrap();
        assert_eq!(e.session().outputs[1].first_channel, 7);
        assert!(step(&mut e, json!({"action":"set_output","name":"Cue","first_channel":-1})).is_err());
        assert!(step(&mut e, json!({"action":"set_output","name":main,"format":"mono"})).is_err());
        assert!(step(&mut e, json!({"action":"rename_output","name":"Cue","new_name":main.to_uppercase()})).is_err());
        let buses = e.session().busses.len();
        e.execute("track.output", &json!({"track":"Kick","output":"cue","create_bus":true})).unwrap();
        assert_eq!(e.session().track_by_name("Kick").unwrap().mixer.output, Route::Hardware("Cue".into()));
        assert_eq!(e.session().busses.len(), buses);
        step(&mut e, json!({"action":"rename_output","name":"cUE","new_name":"Headphones"})).unwrap();
        assert_eq!(e.session().track_by_name("Kick").unwrap().mixer.output, Route::Hardware("Headphones".into()));
        e.execute("track.output", &json!({"track":"Kick","output":"main","create_bus":false})).unwrap();
        assert_eq!(e.session().track_by_name("Kick").unwrap().mixer.output, Route::Main);
        // A route names a bus or an output path, so the two never share a name.
        let verb = e.session().busses[0].name.to_uppercase();
        assert!(step(&mut e, json!({"action":"create_output","name":verb})).is_err());
        assert!(step(&mut e, json!({"action":"rename_output","name":"Headphones","new_name":verb})).is_err());
        assert!(step(&mut e, json!({"action":"create_bus","name":"headphones"})).is_err());
        let bus = e.session().busses[0].name.clone();
        assert!(step(&mut e, json!({"action":"rename_bus","name":bus,"new_name":"HEADPHONES"})).is_err());
    }
    /// A track output chooses among the paths I/O Setup holds: an interface pair's
    /// default name ("Out 9-10") with no path of that name is an unknown name like any other, and
    /// makes no path. Once Default makes the paths, the name routes to its path.
    #[test]
    fn an_output_pair_without_a_path_is_an_unknown_name() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let output = |e: &Engine| e.session().track_by_name("Vox").unwrap().mixer.output.clone();
        let before = output(&e);
        e.execute("track.output", &json!({"track": "Vox", "output": "out 9-10"})).unwrap_err();
        assert_eq!(output(&e), before, "the route did not move");
        assert_eq!(e.session().outputs.len(), 1, "no output path is made");
        assert!(e.session().busses.is_empty());
        // Only `create_bus: true` makes a bus of an unknown name.
        e.execute("track.output", &json!({"track": "Vox", "output": "Out 3-4", "create_bus": true})).unwrap();
        assert!(matches!(output(&e), Route::Bus(_)));
        assert_eq!(e.session().outputs.len(), 1, "no output path is made");

        e.execute("setup.io", &json!({"action": "default_outputs", "channels": 10})).unwrap();
        e.execute("track.output", &json!({"track": "Vox", "output": "out 9-10"})).unwrap();
        assert_eq!(output(&e), Route::Hardware("Out 9-10".into()));
        assert_eq!(e.session().busses.len(), 1, "a path's name makes no bus");
    }

    #[test]
    fn an_audio_input_or_bus_is_refused_on_a_midi_track_and_changes_nothing() {
        let mut e = Engine::default();
        for bus in ["Return", "MIDI:2:Pad"] {
            e.execute("setup.io", &json!({"action": "create_bus", "name": bus})).unwrap();
        }
        let mut new = |kind: &str| e.execute("track.new", &json!({"name": kind, "kind": kind})).unwrap()["tracks"][0].as_u64().unwrap();
        let (audio, midi, instrument) = (new("audio"), new("midi"), new("instrument"));
        for t in [midi, instrument] {
            e.execute("track.input", &json!({"tracks": [t], "input": "MIDI:1:Keys"})).unwrap();
        }
        let before = e.session_arc();
        // A hardware input, a name `create_bus` would make a bus of, busses that exist, the main output.
        for input in ["In 7", "Synth Return", "Return", "MIDI:2:Pad", "main"] {
            for tracks in [vec![midi], vec![instrument], vec![audio, instrument]] {
                let refused = e.execute("track.input", &json!({"tracks": tracks, "input": input}));
                assert!(refused.is_err(), "{input} on {tracks:?}");
                assert_eq!(e.session().tracks, before.tracks, "{input} on {tracks:?}: every track keeps its input");
                assert_eq!(e.session().busses, before.busses, "{input} on {tracks:?}: no bus is made");
            }
        }
        // The audio track alone still takes it.
        e.execute("track.input", &json!({"tracks": [audio], "input": "Return"})).unwrap();
        assert!(matches!(e.session().track(TrackId(audio)).unwrap().mixer.input, Route::Bus(_)));
    }

    /// With `hardware` the name is a hardware input whatever busses there are; without it a bus of that name is taken.
    #[test]
    fn a_hardware_input_is_taken_over_a_bus_of_its_name_when_asked_for() {
        let mut e = Engine::default();
        e.execute("setup.io", &json!({"action": "create_bus", "name": "In 4"})).unwrap();
        let bus = e.session().bus_by_name("In 4").unwrap().id;
        let t = e.execute("track.new", &json!({"name": "Vox"})).unwrap()["tracks"][0].as_u64().unwrap();
        for (input, hardware, expected) in [
            ("In 4", true, Route::Hardware("In 4".into())),
            ("In 4", false, Route::Bus(bus)),
            ("In 9", true, Route::Hardware("In 9".into())),
            ("none", true, Route::None),
        ] {
            e.execute("track.input", &json!({"tracks": [t], "input": input, "hardware": hardware})).unwrap();
            assert_eq!(e.session().track(TrackId(t)).unwrap().mixer.input, expected, "{input}, hardware: {hardware}");
        }
        // `hardware` takes only an input the session exposes: an unknown name is refused, never made a bus.
        for create_bus in [false, true] {
            let before = e.session().track(TrackId(t)).unwrap().mixer.input.clone();
            assert!(e.execute("track.input", &json!({"tracks": [t], "input": "Mic", "hardware": true, "create_bus": create_bus})).is_err());
            assert_eq!(e.session().track(TrackId(t)).unwrap().mixer.input, before, "create_bus: {create_bus}");
        }
        assert_eq!(e.session().busses.len(), 1, "no bus is made for a hardware input");
    }

    /// New Aux tracks start Solo Safe, so a solo leaves effect returns and submixes audible.
    /// Other kinds, the Folder included, do not.
    #[test]
    fn new_aux_tracks_start_solo_safe() {
        let mut e = Engine::default();
        let safe = |e: &Engine, id: u64| e.session().track(TrackId(id)).unwrap().mixer.solo_safe;
        for (kind, expected) in [("aux", true), ("audio", false), ("instrument", false), ("midi", false), ("folder", false)] {
            let ids = e.execute("track.new", &json!({"kind": kind, "count": 2})).unwrap()["tracks"].clone();
            for id in ids.as_array().unwrap() {
                assert_eq!(safe(&e, id.as_u64().unwrap()), expected, "{kind}");
            }
        }
        // Still a plain setting: Solo Safe can be turned off.
        let aux = e.execute("track.new", &json!({"kind": "aux"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.solo_safe", &json!({"tracks": [aux], "value": false})).unwrap();
        assert!(!safe(&e, aux));
    }

    #[test]
    fn comp_from_alternate_playlist() {
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").map(|t| t.id.0).unwrap();
        // Duplicate the playlist, then clear a range on the new active playlist and promote it back from the first.
        e.execute("track.playlist_duplicate", &json!({"track": kick})).unwrap();
        e.execute("edit.clear", &json!({"tracks": [kick], "start": {"seconds": 10.0}, "end": {"seconds": 12.0}})).unwrap();
        let gap = |e: &Engine| {
            e.session().track(soundcraft_model::TrackId(kick)).unwrap().playlist().unwrap().clip_at(e.session().sample_rate.samples(11.0)).is_none()
        };
        assert!(gap(&e));
        e.execute("track.playlist_promote", &json!({"track": kick, "playlist": 0, "start": {"seconds": 10.0}, "end": {"seconds": 12.0}})).unwrap();
        assert!(!gap(&e));
        assert!(e.execute("track.playlist_promote", &json!({"track": kick, "playlist": 1, "start": 0, "end": 10})).is_err());
    }

    fn assert_default_track_duplicate_and_undo(e: &mut Engine, before: &Session, pad: &Track) {
        let undo = e.undo_history().len();
        let default = e.execute("track.duplicate", &json!({"track": pad.id})).unwrap();
        let id = TrackId(default["tracks"][0].as_u64().unwrap());
        let default = e.session().track(id).unwrap();
        assert_ne!(pad.id, default.id);
        assert_eq!(default.name, "Pad.dup");
        assert_eq!(default.active_playlist, pad.active_playlist);
        assert_eq!(default.automation, pad.automation);
        assert_eq!(default.mixer, pad.mixer);
        for (original, copied) in pad.playlists.iter().zip(&default.playlists) {
            assert_eq!(copied.name, original.name);
            assert_eq!(copied.clips.len(), original.clips.len());
            for (clip, copy) in original.clips.iter().zip(&copied.clips) {
                assert_ne!(clip.id, copy.id);
                assert_eq!(clip.content, copy.content);
            }
        }
        assert_eq!(e.session().groups, before.groups);
        assert_eq!(e.undo_history().len(), undo + 1);
        assert!(e.undo());
    }

    #[test]
    fn track_duplicate_options_keep_group_membership_opt_in_and_undo_together() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.playlist_duplicate", &json!({"track": "Pad"})).unwrap();
        e.execute("track.new", &json!({"kind": "vca", "name": "Pad VCA"})).unwrap();
        e.execute("track.vca", &json!({"track": "Pad", "vca": "Pad VCA"})).unwrap();
        e.execute("track.group", &json!({"tracks": ["Pad", "Keys"], "name": "Music", "edit": false})).unwrap();
        let inactive = e.execute("track.group", &json!({"tracks": ["Pad"], "name": "Pad edits", "mix": false})).unwrap();
        e.execute("track.group_toggle", &json!({"group": inactive["group"]})).unwrap();
        e.execute("track.group", &json!({"tracks": ["Snare"], "name": "Drums"})).unwrap();

        let before = e.session_arc();
        let pad = before.track_by_name("Pad").unwrap();
        let keys = before.track_by_name("Keys").unwrap();
        assert_eq!(pad.playlists.len(), 2);
        assert!(pad.playlists.iter().all(|playlist| !playlist.clips.is_empty()));
        assert!(!pad.automation.is_empty() && pad.mixer.inserts.iter().any(Option::is_some) && pad.mixer.sends.iter().any(Option::is_some));
        assert!(keys.instrument.is_some() && pad.mixer.vca.is_some());
        let undo = e.undo_history().len();

        assert_default_track_duplicate_and_undo(&mut e, &before, pad);

        let result = e
            .execute(
                "track.duplicate",
                &json!({
                    "tracks": [pad.id, keys.id, pad.id], "playlists": false, "automation": false, "inserts": false, "sends": false, "groups": true
                }),
            )
            .unwrap();
        let ids: Vec<TrackId> = serde_json::from_value(result["tracks"].clone()).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(e.session().edit.selected_tracks, ids);
        for (id, original) in ids.iter().zip([pad, keys]) {
            let copy = e.session().track(*id).unwrap();
            assert_ne!(copy.id, original.id);
            assert_eq!(copy.playlists.len(), original.playlists.len());
            assert_eq!(copy.active_playlist, original.active_playlist);
            assert!(copy.playlists.iter().zip(&original.playlists).all(|(a, b)| a.name == b.name && a.clips.is_empty()));
            assert!(copy.automation.is_empty());
            assert!(copy.mixer.inserts.iter().all(Option::is_none));
            assert!(copy.mixer.sends.iter().all(Option::is_none));
            assert_eq!(copy.instrument, original.instrument);
            assert_eq!(copy.mixer.vca, original.mixer.vca);
            assert_eq!(e.session().track(original.id), Some(original));
        }
        let mut expected = before.groups.clone();
        expected[0].members.extend_from_slice(&ids);
        expected[1].members.push(ids[0]);
        assert_eq!(e.session().groups, expected);
        assert_eq!(e.session().markers, before.markers);
        assert_eq!(e.undo_history().len(), undo + 1);
        assert!(e.undo());
        assert_eq!(e.session().groups, before.groups);
        assert_eq!(e.session().edit.selected_tracks, before.edit.selected_tracks);
        assert!(ids.iter().all(|id| e.session().track(*id).is_none()));
        assert!(e.redo());
        assert_eq!(e.session().groups, expected);
        assert_eq!(e.session().edit.selected_tracks, ids);
    }

    fn assert_copied_audio_metadata(s: &Session, originals: &[soundcraft_model::ClipId], copies: &[soundcraft_model::ClipId]) {
        assert_eq!(copies.len(), originals.len());
        for (idx, (old, new)) in originals.iter().zip(copies).enumerate() {
            assert_ne!(old, new);
            for (key, value) in [
                (format!("clip_fx.{}.gain", new.0), -6.0 - idx as f64),
                (format!("elastic.{}.test", new.0), 2.0),
                (format!("elastic.{}.literal.{{id}}", new.0), 3.0),
                (format!("clip.bpm.{}", new.0), 120.0),
            ] {
                assert_eq!(s.edit.values.get(&key), Some(&value), "{key}");
            }
            assert_eq!(s.edit.flag(&format!("clip_fx.bypass.{}", new.0)), idx == 1);
            assert_eq!(s.edit.values.get(&format!("clip_fx.0{}.legacy", old.0)), Some(&17.0));
            assert!(!s.edit.values.contains_key(&format!("clip_fx.{}.legacy", new.0)));
        }
    }

    #[test]
    fn duplicate_playlists_keep_clip_settings_and_midi_restore_data_on_fresh_ids() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.playlist_duplicate", &json!({"track": "Pad"})).unwrap();
        let s = e.session_mut();
        let pad = s.track_by_name("Pad").unwrap();
        let old_audio: Vec<_> = pad.playlists.iter().map(|playlist| playlist.clips[0].id).collect();
        let old_midi = s.track_by_name("Keys").unwrap().clips()[0].id;
        let ClipContent::Midi { sequence } = &mut s.find_clip_mut(old_midi).unwrap().content else {
            panic!("instrument fixture needs a MIDI performance");
        };
        let original = sequence.clone();
        sequence.notes[0].velocity = if sequence.notes[0].velocity == 1 { 2 } else { 1 };
        let edited = sequence.clone();
        s.midi_originals.insert(old_midi.0, original.clone());
        for (idx, id) in old_audio.iter().enumerate() {
            s.edit.values.insert(format!("clip_fx.{}.gain", id.0), -6.0 - idx as f64);
            s.edit.values.insert(format!("elastic.{}.test", id.0), 2.0);
            s.edit.values.insert(format!("elastic.{}.literal.{{id}}", id.0), 3.0);
            s.edit.values.insert(format!("clip.bpm.{}", id.0), 120.0);
            s.edit.values.insert(format!("clip_fx.0{}.legacy", id.0), 17.0);
        }
        s.edit.set_flag(&format!("clip_fx.bypass.{}", old_audio[1].0), true);
        let before = e.session_arc();
        let undo = e.undo_history().len();

        e.execute("track.duplicate", &json!({"tracks": ["Pad", "Keys"], "playlists": true})).unwrap();
        let s = e.session();
        let pad_copy = s.track_by_name("Pad.dup").unwrap();
        let midi_copy = s.track_by_name("Keys.dup").unwrap().clips()[0].id;
        let copied_audio: Vec<_> = pad_copy.playlists.iter().map(|playlist| playlist.clips[0].id).collect();
        assert_ne!(midi_copy, old_midi);
        assert_eq!(s.midi_originals.get(&old_midi.0), Some(&original));
        assert_copied_audio_metadata(s, &old_audio, &copied_audio);
        assert_eq!(e.undo_history().len(), undo + 1);
        assert!(e.undo());
        assert_eq!(e.session().edit.values, before.edit.values);
        assert_eq!(e.session().edit.flags, before.edit.flags);
        assert_eq!(e.session().midi_originals, before.midi_originals);
        assert!(e.redo());
        assert_eq!(&e.session().find_clip(midi_copy).unwrap().1.content, &ClipContent::Midi { sequence: edited.clone() });
        let restored = e.execute("event.restore_performance", &json!({"clips": [midi_copy.0]})).unwrap();
        assert_eq!(restored["clips"], 1, "the copied clip can restore its saved performance after redo");
        assert_eq!(e.session().midi_originals.get(&midi_copy.0), Some(&original));
        assert_eq!(&e.session().find_clip(midi_copy).unwrap().1.content, &ClipContent::Midi { sequence: original });
        assert_eq!(&e.session().find_clip(old_midi).unwrap().1.content, &ClipContent::Midi { sequence: edited.clone() });
        assert!(e.undo());
        assert_eq!(&e.session().find_clip(midi_copy).unwrap().1.content, &ClipContent::Midi { sequence: edited });
        assert!(e.undo());

        e.execute("track.duplicate", &json!({"tracks": ["Pad", "Keys"], "playlists": false})).unwrap();
        let s = e.session();
        assert!(s.track_by_name("Pad.dup").unwrap().playlists.iter().all(|playlist| playlist.clips.is_empty()));
        assert!(s.track_by_name("Keys.dup").unwrap().clips().is_empty());
        assert_eq!(s.edit.values, before.edit.values);
        assert_eq!(s.edit.flags, before.edit.flags);
        assert_eq!(s.midi_originals, before.midi_originals);
    }

    #[test]
    fn copied_inactive_playlist_keeps_its_saved_midi_performance_after_reopen() {
        use soundcraft_midi::{Note, Sequence};
        use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};

        let mut session = Session::default();
        let source = session.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("MIDI source"));
        let mut e = crate::Engine::new(session);
        e.execute("track.playlist_new", &json!({"track": source.0, "name": "Second take"})).unwrap();
        let mut performance = Sequence::default();
        performance.notes.push(Note { pitch: 60, velocity: 96, release_velocity: 64, channel: 0, start: 0, length: 960 });
        let mut edited = performance.clone();
        edited.notes[0].velocity = 32;
        let session = e.session_mut();
        let old_clip = session.new_clip_id();
        let alternate = session.track_mut(source).unwrap().playlist_mut().unwrap();
        alternate.clips.push(Clip::midi(old_clip, "Second take", 0, 48_000, edited.clone()));
        session.midi_originals.insert(old_clip.0, performance.clone());

        e.execute("track.playlist_select", &json!({"track": source.0, "index": 0})).unwrap();
        e.execute("track.duplicate", &json!({"tracks": [source.0], "playlists": true})).unwrap();
        let duplicate = e.session().track_by_name("MIDI source.dup").unwrap();
        assert_eq!(duplicate.active_playlist, 0);
        assert!(duplicate.clips().is_empty());
        let (copied_track, copied_clip) = (duplicate.id, duplicate.playlists[1].clips[0].id);
        assert_ne!(copied_clip, old_clip);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("copied.scraft");
        e.execute("session.save", &json!({"path": file})).unwrap();
        let mut reopened = crate::Engine::default();
        reopened.execute("session.open", &json!({"path": file})).unwrap();
        let duplicate = reopened.session().track(copied_track).unwrap();
        assert_eq!(duplicate.active_playlist, 0);
        assert_eq!(duplicate.playlists[1].clips[0].id, copied_clip);
        assert!(reopened.undo_history().is_empty());

        reopened.execute("track.playlist_select", &json!({"track": copied_track.0, "index": 1})).unwrap();
        let restored = reopened.execute("event.restore_performance", &json!({"clips": [copied_clip.0]})).unwrap();
        assert_eq!(restored["clips"], 1, "the saved inactive playlist must retain the copied backup");
        assert_eq!(&reopened.session().find_clip(copied_clip).unwrap().1.content, &ClipContent::Midi { sequence: performance.clone() });
        let original = reopened.session().track(source).unwrap();
        assert_eq!(&original.playlists[1].clips[0].content, &ClipContent::Midi { sequence: edited });
        assert_eq!(reopened.session().midi_originals.get(&old_clip.0), Some(&performance));
    }

    #[test]
    fn declining_a_duplicate_at_the_clip_metadata_limit_keeps_the_active_gesture() {
        let mut e = crate::demo::demo_engine();
        let target = e.session().track_by_name("Kick").unwrap();
        let old_id = target.clips()[0].id;
        let original_volume = target.mixer.volume_db;
        let gain_key = format!("clip_fx.{}.gain", old_id.0);
        let s = e.session_mut();
        s.edit.values.insert(gain_key, -6.0);
        // More settings on the clip than Duplicate and Repeat copy: a track copy has no such limit.
        let own = |key: &String| key.ends_with(&format!(".{}", old_id.0)) || key.contains(&format!(".{}.", old_id.0));
        let held = s.edit.values.keys().chain(s.edit.flags.iter()).filter(|key| own(key)).count();
        let extra = 65_537 - held;
        s.edit.values.extend((0..extra).map(|i| (format!("elastic.{}.{i}", old_id.0), 0.0)));

        let moved_volume = original_volume - 1.0;
        e.execute_merged("mix.volume", &json!({"track": "Kick", "db": moved_volume}), "fader").unwrap();
        assert_eq!(e.session().track_by_name("Kick").unwrap().mixer.volume_db, moved_volume);
        assert_eq!(e.merge_key(), Some("fader"));
        let before = e.session_arc();
        let history = e.undo_history();
        // A refused duplicate changes nothing and leaves the gesture open.
        e.execute("track.duplicate", &json!({"tracks": ["No such track"], "playlists": true})).unwrap_err();
        assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()));
        assert_eq!(e.undo_history(), history);
        assert_eq!(e.merge_key(), Some("fader"));
        assert!(e.cancel_merge("fader"));
        assert_eq!(e.session().track_by_name("Kick").unwrap().mixer.volume_db, original_volume);

        // The track with more settings than the limit is copied whole.
        let held_before = e.session().edit.values.len() + e.session().edit.flags.len();
        e.execute("track.duplicate", &json!({"tracks": ["Kick"], "playlists": true})).unwrap();
        let s = e.session();
        let new = s.track_by_name("Kick.dup").unwrap().clips()[0].id;
        assert_eq!(s.edit.values.get(&format!("clip_fx.{}.gain", new.0)), Some(&-6.0));
        assert_eq!(s.edit.values.get(&format!("elastic.{}.0", new.0)), Some(&0.0));
        assert_eq!(s.edit.values.len() + s.edit.flags.len(), held_before + 65_537);
    }

    #[test]
    fn duplicating_a_track_counts_only_the_settings_the_copy_adds() {
        let mut e = crate::demo::demo_engine();
        let old_id = e.session().track_by_name("Kick").unwrap().clips()[0].id;
        let s = e.session_mut();
        s.edit.values.insert(format!("clip_fx.{}.gain", old_id.0), -6.0);
        let extra = 65_536 - s.edit.values.len().min(65_536) - s.edit.flags.len().min(65_536);
        s.edit.values.extend((0..extra).map(|i| (format!("other-setting-{i}"), 0.0)));
        let held = s.edit.values.len() + s.edit.flags.len();
        assert!(held >= 65_536);

        e.execute("track.duplicate", &json!({"tracks": ["Kick"], "playlists": true})).unwrap();
        let s = e.session();
        let new = s.track_by_name("Kick.dup").unwrap().clips()[0].id;
        assert_eq!(s.edit.values.get(&format!("clip_fx.{}.gain", new.0)), Some(&-6.0));
        assert_eq!(s.edit.values.len() + s.edit.flags.len(), held + 1);
    }

    /// Copying a range of an alternate playlist to the main one: between the first and the last clip
    /// copied, the main playlist takes exactly what the alternate holds, its gaps included; the empty
    /// space at the range's edges, before the first clip and after the last, leaves the main playlist
    /// as it was. A range with no clip changes nothing and makes no undo step.
    #[test]
    fn promote_clears_the_gaps_between_copied_clips_but_not_the_empty_edges() {
        use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackKind};
        let at = |secs: f64| (secs * 48_000.0) as i64;
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A1"));
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "main", SourceId(1), 0, 0, at(10.0)));
        let mut e = Engine::new(s);
        e.execute("track.playlist_new", &json!({"track": t.0})).unwrap();
        for start in [2.0, 5.0] {
            let s = e.session_mut();
            let id = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::audio(id, "alt", SourceId(2), 0, at(start), at(1.0)));
        }
        e.execute("track.playlist_select", &json!({"track": t.0, "index": 0})).unwrap();
        let main = |e: &Engine| {
            e.session()
                .track(t)
                .unwrap()
                .clips()
                .iter()
                .map(|c| {
                    (
                        c.start,
                        c.end(),
                        match c.content {
                            soundcraft_model::ClipContent::Audio { source, .. } => Some(source.0),
                            _ => None,
                        },
                    )
                })
                .collect::<Vec<_>>()
        };
        let before = main(&e);
        let history = e.undo_history();

        e.execute("track.playlist_promote", &json!({"track": t.0, "playlist": 1, "start": at(3.2), "end": at(4.8)})).unwrap();
        assert_eq!(main(&e), before, "a range of empty space changes nothing");
        assert_eq!(e.undo_history(), history, "and makes no undo step");

        e.execute("track.playlist_promote", &json!({"track": t.0, "playlist": 1, "start": at(1.5), "end": at(6.5)})).unwrap();
        assert_eq!(
            main(&e),
            [(0, at(2.0), Some(1)), (at(2.0), at(3.0), Some(2)), (at(5.0), at(6.0), Some(2)), (at(6.0), at(10.0), Some(1))],
            "1.5-2 and 6-6.5 keep the main audio; 3-5 is cleared"
        );
        assert!(e.undo());
        assert_eq!(main(&e), before, "one undo restores the main playlist");
    }

    #[test]
    fn group_modify_changes_name_membership_and_linking() {
        let mut e = crate::demo::demo_engine();
        let g = e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
        // Every field at once, the way the dialog submits it.
        let r = e.execute("track.group_modify", &json!({"group": g, "name": "Rhythm", "tracks": ["Kick", "Bass"], "edit": false})).unwrap();
        assert_eq!(r["name"], "Rhythm");
        let gr = e.session().groups.iter().find(|x| x.id.0 == g).unwrap().clone();
        assert_eq!(gr.name, "Rhythm");
        assert_eq!(gr.members, vec![e.session().track_by_name("Kick").unwrap().id, e.session().track_by_name("Bass").unwrap().id]);
        assert!(!gr.edit);
        assert!(gr.mix, "an omitted field keeps its value");
        assert_eq!(gr.letter, 'a', "the letter is the group's stable id and never changes");
        // Omitting `tracks` leaves membership alone rather than falling back to the selection.
        e.execute("edit.select", &json!({"tracks": ["Pad"], "exact": true})).unwrap();
        e.execute("track.group_modify", &json!({"group": g, "name": "Rhythm Section"})).unwrap();
        assert_eq!(e.session().groups.iter().find(|x| x.id.0 == g).unwrap().members, gr.members);
        // Resolving the group by its new name keeps working, so names stay unique and non-empty.
        e.execute("track.group", &json!({"tracks": ["Pad"], "name": "Pads"})).unwrap();
        assert!(e.execute("track.group_modify", &json!({"group": "Pads", "name": "Rhythm Section"})).is_err());
        assert!(e.execute("track.group_modify", &json!({"group": g, "name": "  "})).is_err());
        assert!(e.execute("track.group_modify", &json!({"group": g, "tracks": []})).is_err());
        assert!(e.execute("track.group_modify", &json!({"group": g, "tracks": "Kick"})).is_err(), "`tracks` must be an array");
        assert!(e.execute("track.group_modify", &json!({"group": g, "tracks": ["Kick", "Kick"]})).is_ok());
        assert_eq!(e.session().groups.iter().find(|x| x.id.0 == g).unwrap().members.len(), 1, "a repeated track is listed once");
        assert!(e.execute("track.group_modify", &json!({"group": 9999, "name": "x"})).is_err());
        assert_eq!(e.session().groups.iter().find(|x| x.id.0 == g).unwrap().name, "Rhythm Section", "a rejected call changes nothing");
    }

    #[test]
    fn group_duplicate_copies_tracks_and_settings_under_a_free_letter() {
        let mut e = crate::demo::demo_engine();
        let g = e.execute("track.group", &json!({"tracks": ["Snare", "Kick"], "name": "Drums", "mix": false})).unwrap()["group"].as_u64().unwrap();
        e.execute("track.group_toggle", &json!({"group": g})).unwrap();
        let r = e.execute("track.group_duplicate", &json!({"group": "Drums"})).unwrap();
        let groups = &e.session().groups;
        let (a, b) = (groups.iter().find(|x| x.id.0 == g).unwrap(), groups.iter().find(|x| Some(x.id.0) == r["group"].as_u64()).unwrap());
        assert_eq!((&b.members, b.edit, b.mix, b.active, &b.attributes), (&a.members, a.edit, a.mix, a.active, &a.attributes));
        assert_ne!(a.letter, b.letter);
        assert_ne!(a.name, b.name, "names stay unique, so either group can be found by name");
        // A second copy also gets a name of its own.
        let r2 = e.execute("track.group_duplicate", &json!({"group": g})).unwrap();
        assert_ne!(r2["name"], r["name"]);
        assert!(e.execute("track.group_duplicate", &json!({"group": g, "name": "Drums"})).is_err());
        assert!(e.execute("track.group_duplicate", &json!({"group": 9999})).is_err());
        // With every letter taken there is no copy to make.
        while e.session().groups.len() < 26 {
            e.execute("track.group", &json!({"tracks": ["Pad"]})).unwrap();
        }
        let before = e.session().groups.len();
        assert!(e.execute("track.group_duplicate", &json!({"group": g})).is_err());
        assert_eq!(e.session().groups.len(), before);
    }

    #[test]
    fn duplicated_group_names_stay_unique_after_cutting_to_length() {
        let max = soundcraft_model::MAX_NAME_CHARS;
        for ch in ['A', 'é', '鼓'] {
            let mut e = crate::demo::demo_engine();
            let long: String = std::iter::repeat_n(ch, max).collect();
            let g = e.execute("track.group", &json!({"tracks": ["Kick"], "name": long})).unwrap()["group"].as_u64().unwrap();
            let a = e.execute("track.group_duplicate", &json!({"group": g})).unwrap()["name"].as_str().unwrap().to_string();
            let b = e.execute("track.group_duplicate", &json!({"group": g})).unwrap()["name"].as_str().unwrap().to_string();
            let names: Vec<&str> = e.session().groups.iter().map(|x| x.name.as_str()).collect();
            assert!(names.iter().all(|n| n.chars().count() <= max), "{ch}: every name fits: {names:?}");
            let unique: std::collections::HashSet<&&str> = names.iter().collect();
            assert_eq!(unique.len(), names.len(), "{ch}: every name is its own: {names:?}");
            assert!(a.ends_with(" copy") && b.ends_with(" copy 2"), "{ch}: the copies say what they are: {a:?}, {b:?}");
            // A given name that differs from a taken one only past the limit is that name.
            let past = format!("{long}zz");
            assert!(e.execute("track.group_duplicate", &json!({"group": g, "name": past})).is_err(), "{ch}");
            assert_eq!(e.session().groups.len(), 3, "{ch}: a refused copy adds nothing");
        }
    }

    #[test]
    fn group_duplicate_takes_the_first_free_letter_and_keeps_every_setting() {
        let mut e = crate::demo::demo_engine();
        let mut ids = Vec::new();
        for n in ["A", "B", "C"] {
            ids.push(e.execute("track.group", &json!({"tracks": ["Kick"], "name": n})).unwrap()["group"].as_u64().unwrap());
        }
        e.execute("track.ungroup", &json!({"group": ids[1]})).unwrap();
        let attributes: Vec<String> = vec!["mute".into(), "pan".into()];
        if let Some(gr) = e.session_mut().groups.iter_mut().find(|x| x.id.0 == ids[2]) {
            gr.attributes = attributes.clone();
        }
        let r = e.execute("track.group_duplicate", &json!({"group": ids[2]})).unwrap();
        assert_eq!(r["letter"], "b", "the letter b's deleted group left free");
        let copy = e.session().groups.iter().find(|x| Some(x.id.0) == r["group"].as_u64()).unwrap();
        assert_eq!(copy.attributes, attributes, "the linked controls are copied too");
        // The dialog's values replace the copied ones.
        let r = e.execute("track.group_duplicate", &json!({"group": ids[2], "name": "D", "tracks": ["Snare"], "edit": false})).unwrap();
        let copy = e.session().groups.iter().find(|x| Some(x.id.0) == r["group"].as_u64()).unwrap();
        assert_eq!(
            (copy.name.as_str(), copy.members.clone(), copy.edit, copy.mix),
            ("D", vec![e.session().track_by_name("Snare").unwrap().id], false, true)
        );
    }

    #[test]
    fn reveal_shows_a_hidden_track_and_opens_its_folders() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Kick"], "name": "F"})).unwrap();
        e.execute("track.folder_toggle", &json!({"track": "F", "open": false})).unwrap();
        e.execute("track.hide", &json!({"tracks": ["Kick", "F"], "hidden": true})).unwrap();
        let shown = |e: &Engine| e.session().track_shown(e.session().track_by_name("Kick").unwrap());
        assert!(!shown(&e));
        e.execute("track.reveal", &json!({"track": "Kick"})).unwrap();
        assert!(shown(&e), "the track and its folder are shown, and the folder is open");
        assert!(e.execute("track.reveal", &json!({"track": "Nope"})).is_err());
    }

    /// Show Only Tracks in Group hides the row of a folder holding the group's track and leaves the folder open, so
    /// the track is still shown: revealing it changes nothing, keeps the folder row hidden and adds no undo step.
    #[test]
    fn reveal_leaves_a_hidden_folder_row_above_a_shown_track_alone() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Kick"], "name": "F"})).unwrap();
        let g = e.execute("track.group", &json!({"tracks": ["Kick"], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
        e.execute("track.group_show_only", &json!({"group": g})).unwrap();
        let folder_hidden = |e: &Engine| e.session().track_by_name("F").unwrap().hidden;
        assert!(folder_hidden(&e), "Show Only hides the folder's row");
        assert!(e.session().track_shown(e.session().track_by_name("Kick").unwrap()), "and still shows Kick");
        let before = e.undo_label().map(str::to_string);
        let r = e.execute("track.reveal", &json!({"track": "Kick"})).unwrap();
        assert_eq!(r["changed"], json!(false), "Kick was already shown");
        assert!(folder_hidden(&e), "the folder row stays hidden");
        assert_eq!(e.undo_label().map(str::to_string), before, "the reveal added no undo step");
    }

    #[test]
    fn the_suggested_copy_name_is_accepted_as_it_will_be_stored() {
        let mut e = crate::demo::demo_engine();
        let g = e.execute("track.group", &json!({"tracks": ["Kick"], "name": " Lead"})).unwrap()["group"].as_u64().unwrap();
        e.execute("track.group", &json!({"tracks": ["Kick"], "name": "Lead copy"})).unwrap();
        let suggested = duplicate_group_name(e.session(), " Lead");
        let r = e.execute("track.group_duplicate", &json!({"group": g, "name": suggested}));
        assert!(r.is_ok(), "the dialog's OK with the suggested name {suggested:?} makes the copy: {r:?}");
        let names: Vec<&str> = e.session().groups.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), names.len(), "{names:?}");
    }

    #[test]
    fn showing_what_is_already_shown_adds_no_undo_step() {
        let mut e = crate::demo::demo_engine();
        let g = e.execute("track.group", &json!({"tracks": ["Kick"], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
        e.execute("track.rename", &json!({"track": "Bass", "name": "Bass 2"})).unwrap();
        e.mark_clean();
        // Kick is shown, and so are all the group's tracks: neither call finds anything to change.
        e.execute("track.reveal", &json!({"track": "Kick"})).unwrap();
        e.execute("track.group_hide", &json!({"group": g, "hidden": false})).unwrap();
        assert_eq!(e.undo_label(), Some("Rename Track"), "the first Undo still undoes the rename");
        assert!(!e.is_dirty(), "and the session stays clean");
        // A repeated Show Only or Hide changes nothing, so one Undo takes back the call that did.
        let hidden = |e: &Engine| e.session().tracks.iter().filter(|t| t.hidden).count();
        for (cmd, after_undo) in [("track.group_show_only", 0), ("track.group_hide", 0)] {
            e.execute(cmd, &json!({"group": g})).unwrap();
            e.execute(cmd, &json!({"group": g})).unwrap();
            e.undo();
            assert_eq!(hidden(&e), after_undo, "{cmd}: one Undo shows every track again");
        }
    }

    #[test]
    fn reveal_opens_every_folder_up_the_chain_and_refuses_one_nested_too_deep() {
        let mut e = crate::demo::demo_engine();
        // Kick in F1 in F2 in F3, every folder closed and hidden.
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Kick"], "name": "F1"})).unwrap();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["F1"], "name": "F2"})).unwrap();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["F2"], "name": "F3"})).unwrap();
        for f in ["F1", "F2", "F3"] {
            e.execute("track.folder_toggle", &json!({"track": f, "open": false})).unwrap();
        }
        e.execute("track.hide", &json!({"tracks": ["Kick", "F1", "F2", "F3"], "hidden": true})).unwrap();
        e.execute("track.reveal", &json!({"track": "Kick"})).unwrap();
        assert!(e.session().track_shown(e.session().track_by_name("Kick").unwrap()), "every folder above it opened");
        // Snare in 64 folders: past what the model shows, so revealing it is refused and changes nothing.
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Snare"], "name": "D0"})).unwrap();
        for i in 1..64 {
            e.execute("track.move_to_new_folder", &json!({"tracks": [format!("D{}", i - 1)], "name": format!("D{i}")})).unwrap();
        }
        e.execute("track.hide", &json!({"tracks": ["Snare"], "hidden": true})).unwrap();
        let before = e.undo_label().map(str::to_string);
        assert!(e.execute("track.reveal", &json!({"track": "Snare"})).is_err());
        assert!(e.session().track_by_name("Snare").unwrap().hidden, "a refused reveal changes nothing");
        assert_eq!(e.undo_label().map(str::to_string), before);
    }

    /// Scroll to Track selects a hidden track, which a reveal can show, but refuses one nested deeper than the model
    /// shows before it touches the selection: the command has no undo step to give it back.
    #[test]
    fn scroll_to_refuses_a_track_nested_too_deep_without_changing_the_selection() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Snare"], "name": "D0"})).unwrap();
        for i in 1..64 {
            e.execute("track.move_to_new_folder", &json!({"tracks": [format!("D{}", i - 1)], "name": format!("D{i}")})).unwrap();
        }
        e.execute("track.hide", &json!({"tracks": ["Kick"], "hidden": true})).unwrap();
        e.execute("track.scroll_to", &json!({"track": "Kick"})).unwrap();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        assert_eq!(e.session().edit.selected_tracks, vec![kick], "a hidden track is selected, to be revealed");

        assert!(e.execute("track.scroll_to", &json!({"track": "Snare"})).is_err());
        assert_eq!(e.session().edit.selected_tracks, vec![kick], "the refused call left the selection as it was");
    }

    /// A reveal that finds no flag to change still checks the track is shown: a track already in
    /// view is a success with no undo step, but one nested deeper than the model shows, with every
    /// folder above it open and shown, is refused rather than reported as revealed.
    #[test]
    fn reveal_with_nothing_to_change_succeeds_only_when_the_track_is_shown() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Snare"], "name": "D0"})).unwrap();
        for i in 1..64 {
            e.execute("track.move_to_new_folder", &json!({"tracks": [format!("D{}", i - 1)], "name": format!("D{i}")})).unwrap();
        }
        let snare = e.session().track_by_name("Snare").unwrap().id;
        let open_and_shown = |e: &Engine| e.session().tracks.iter().all(|t| !t.hidden && (t.kind != TrackKind::Folder || t.folder_open));
        assert!(open_and_shown(&e), "no flag stands in the way");
        assert!(!e.session().track_shown(e.session().track(snare).unwrap()), "the model still can't show a track this deep");
        e.mark_clean();
        let before = e.undo_label().map(str::to_string);

        let r = e.execute("track.reveal", &json!({"track": "Kick"})).unwrap();
        assert_eq!(r["changed"], json!(false), "Kick is already in view");
        let err = e.execute("track.reveal", &json!({"track": "Snare"}));
        assert!(err.is_err(), "a track the model can't show is not reported as revealed: {err:?}");
        assert!(open_and_shown(&e), "the refused reveal changed nothing");
        assert_eq!(e.undo_label().map(str::to_string), before, "neither call added an undo step");
        assert!(!e.is_dirty());
    }

    #[test]
    fn group_hide_show_only_and_show_all_change_track_visibility() {
        let mut e = crate::demo::demo_engine();
        let g = e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
        let hidden = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().hidden;
        e.execute("track.group_hide", &json!({"group": g})).unwrap();
        assert!(hidden(&e, "Kick") && hidden(&e, "Snare") && !hidden(&e, "Bass"));
        e.execute("track.group_show_only", &json!({"group": "Drums"})).unwrap();
        assert!(!hidden(&e, "Kick") && !hidden(&e, "Snare"), "the group's tracks come back");
        assert!(e.session().tracks.iter().filter(|t| t.name != "Kick" && t.name != "Snare").all(|t| t.hidden), "every other track is hidden");
        e.execute("track.show_all", &json!({})).unwrap();
        assert!(e.session().tracks.iter().all(|t| !t.hidden));
        // With nothing hidden it changes nothing, like the other group commands: no error and no undo step.
        let before = e.undo_label().map(str::to_string);
        let r = e.execute("track.show_all", &json!({})).expect("nothing to show is not an error");
        assert_eq!(r["changed"], json!(false));
        assert_eq!(e.undo_label().map(str::to_string), before);
        assert!(e.execute("track.group_hide", &json!({"group": 9999})).is_err());
    }

    #[test]
    fn group_show_only_opens_a_shallow_members_folders_whatever_the_member_order() {
        // Kick in F1 in … in F65, so a walk up from Kick stops at the depth the model shows. F63 sits in
        // F64 in F65, well within it: Show Only must open both, whichever member is walked first.
        for kick_first in [true, false] {
            let mut e = crate::demo::demo_engine();
            e.execute("track.move_to_new_folder", &json!({"tracks": ["Kick"], "name": "F1"})).unwrap();
            for i in 2..=65 {
                e.execute("track.move_to_new_folder", &json!({"tracks": [format!("F{}", i - 1)], "name": format!("F{i}")})).unwrap();
            }
            e.execute("track.folder_toggle", &json!({"track": "F65", "open": false})).unwrap();
            let members = if kick_first { ["Kick", "F63"] } else { ["F63", "Kick"] };
            let g = e.execute("track.group", &json!({"tracks": members, "name": "Deep"})).unwrap()["group"].as_u64().unwrap();
            e.execute("track.group_show_only", &json!({"group": g})).unwrap();
            let s = e.session();
            assert!(s.track_shown(s.track_by_name("F63").unwrap()), "kick first {kick_first}: F63 is shown, F64 and F65 open");
        }
    }

    /// Show Only of a group none of whose tracks the model can show (here its one track sits under
    /// 64 open folders) is refused before it hides anything: every row that was shown stays shown,
    /// and Undo and Redo still step through the history as before.
    #[test]
    fn group_show_only_is_refused_when_no_member_can_be_shown() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Snare"], "name": "D0"})).unwrap();
        for i in 1..64 {
            e.execute("track.move_to_new_folder", &json!({"tracks": [format!("D{}", i - 1)], "name": format!("D{i}")})).unwrap();
        }
        let g = e.execute("track.group", &json!({"tracks": ["Snare"], "name": "Deep"})).unwrap()["group"].as_u64().unwrap();
        let shown = |e: &Engine| e.session().tracks.iter().filter(|t| e.session().track_shown(t)).map(|t| t.id).collect::<Vec<_>>();
        let before = shown(&e);
        assert!(before.contains(&e.session().track_by_name("Kick").unwrap().id), "Kick is in view");
        let label = e.undo_label().map(str::to_string);
        assert!(!group_show_only_available(e.session(), GroupId(g)), "the menu doesn't offer it");

        let err = e.execute("track.group_show_only", &json!({"group": g}));
        assert!(err.is_err(), "a view with no track of the group in it is refused: {err:?}");
        assert_eq!(shown(&e), before, "nothing was hidden; Kick is still in view");
        assert_eq!(e.undo_label().map(str::to_string), label, "the refusal added no undo step");
        e.undo();
        assert!(e.session().groups.iter().all(|x| x.id.0 != g), "Undo takes back the group's creation");
        e.redo();
        assert!(e.session().groups.iter().any(|x| x.id.0 == g), "and Redo makes it again");
        assert_eq!(shown(&e), before);
    }

    #[test]
    fn group_show_only_opens_the_closed_folders_holding_its_tracks() {
        let mut e = crate::demo::demo_engine();
        // Kick in Inner in Outer, both closed; Snare loose. The group is Kick and Snare.
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Kick"], "name": "Inner"})).unwrap();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Inner"], "name": "Outer"})).unwrap();
        for f in ["Inner", "Outer"] {
            e.execute("track.folder_toggle", &json!({"track": f, "open": false})).unwrap();
        }
        let g = e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
        // Hide everything else by hand, so only the closed folders keep Kick out of sight.
        let others: Vec<u64> = e.session().tracks.iter().filter(|t| t.name != "Kick" && t.name != "Snare").map(|t| t.id.0).collect();
        e.execute("track.hide", &json!({"tracks": others, "hidden": true})).unwrap();
        let shown = |e: &Engine, n: &str| e.session().track_shown(e.session().track_by_name(n).unwrap());
        assert!(!shown(&e, "Kick"));
        assert!(group_show_only_changes(e.session(), GroupId(g)), "the menu offers it while Kick is out of sight");
        e.execute("track.group_show_only", &json!({"group": g})).unwrap();
        assert!(shown(&e, "Kick") && shown(&e, "Snare"), "both of the group's tracks are shown");
        let s = e.session();
        assert!(
            s.tracks.iter().filter(|t| t.name != "Kick" && t.name != "Snare").all(|t| t.hidden),
            "every other track is hidden, the folders' own rows too"
        );
        assert!(!group_show_only_changes(s, GroupId(g)), "and then there is nothing left to do");
        e.undo();
        assert!(!shown(&e, "Kick"), "undo closes the folders again");
    }

    #[test]
    fn folder_routes_members_through_its_bus() {
        let mut e = crate::demo::demo_engine();
        let r = e.execute("track.move_to_new_folder", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
        assert!(r["bus"].is_u64());
        let s = e.session();
        let kick = s.track_by_name("Kick").unwrap();
        let snare = s.track_by_name("Snare").unwrap();
        let folder = s.tracks.iter().find(|track| track.kind == TrackKind::Folder).unwrap();
        assert!(matches!(kick.mixer.output, Route::Bus(_)));
        assert_eq!(folder.mixer.input, kick.mixer.output);
        assert_eq!(folder.mixer.input, snare.mixer.output);
        assert_eq!(s.track_index(folder.id).unwrap() + 1, s.track_index(kick.id).unwrap());
        assert_eq!(s.track_index(kick.id).unwrap() + 1, s.track_index(snare.id).unwrap());
    }

    #[test]
    fn empty_folder_owns_a_unique_bus_and_renames_it() {
        let mut e = crate::demo::demo_engine();
        let first = e.execute("track.new", &json!({"kind": "folder", "name": "Guitars"})).unwrap();
        let second = e.execute("track.new", &json!({"kind": "folder", "name": "Vocals"})).unwrap();
        let first = TrackId(first["tracks"][0].as_u64().unwrap());
        let second = TrackId(second["tracks"][0].as_u64().unwrap());
        let first_bus = match e.session().track(first).unwrap().mixer.input {
            Route::Bus(bus) => bus,
            _ => panic!("folder did not receive a bus"),
        };
        let second_bus = match e.session().track(second).unwrap().mixer.input {
            Route::Bus(bus) => bus,
            _ => panic!("folder did not receive a bus"),
        };
        assert_ne!(first_bus, second_bus);
        e.session_mut().add_bus("Percussion Bus", ChannelFormat::Stereo);
        e.execute("track.rename", &json!({"track": first.0, "name": "Percussion"})).unwrap();
        let renamed = e.session().busses.iter().find(|bus| bus.id == first_bus).unwrap();
        assert_eq!(renamed.name, "Percussion Bus 2");
    }

    #[test]
    fn tracks_can_move_between_nested_folders_and_leave() {
        let mut e = crate::demo::demo_engine();
        let outer = e.execute("track.new", &json!({"kind": "folder", "name": "Band"})).unwrap();
        let inner = e.execute("track.new", &json!({"kind": "folder", "name": "Drums"})).unwrap();
        let outer = TrackId(outer["tracks"][0].as_u64().unwrap());
        let inner = TrackId(inner["tracks"][0].as_u64().unwrap());

        e.execute("track.move_to_folder", &json!({"tracks": ["Kick"], "folder": inner.0})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": [inner.0], "folder": outer.0})).unwrap();
        let inner_bus = match e.session().track(inner).unwrap().mixer.input {
            Route::Bus(bus) => bus,
            _ => panic!("folder did not receive a bus"),
        };
        let outer_bus = match e.session().track(outer).unwrap().mixer.input {
            Route::Bus(bus) => bus,
            _ => panic!("folder did not receive a bus"),
        };
        assert!(e.execute("track.move_to_folder", &json!({"tracks": [outer.0], "folder": inner.0})).is_err());

        let kick = e.session().track_by_name("Kick").unwrap();
        assert_eq!(kick.folder, Some(inner));
        assert_eq!(kick.mixer.output, e.session().track(inner).unwrap().mixer.input);
        assert_eq!(e.session().track_index(outer).unwrap() + 1, e.session().track_index(inner).unwrap());
        assert_eq!(e.session().track_index(inner).unwrap() + 1, e.session().track_index(kick.id).unwrap());

        e.execute("track.remove_from_folder", &json!({"tracks": ["Kick"]})).unwrap();
        let kick = e.session().track_by_name("Kick").unwrap();
        assert_eq!(kick.folder, Some(outer));
        assert_eq!(kick.mixer.output, e.session().track(outer).unwrap().mixer.input);

        e.execute("track.move_to_folder", &json!({"tracks": ["Kick"], "folder": inner.0})).unwrap();
        e.execute("track.remove_from_folder", &json!({"tracks": [inner.0]})).unwrap();
        let inner_track = e.session().track(inner).unwrap();
        let kick = e.session().track_by_name("Kick").unwrap();
        assert_eq!(inner_track.folder, None);
        assert_eq!(inner_track.mixer.output, Route::Main);
        assert_eq!(kick.folder, Some(inner));
        assert_eq!(e.session().track_index(inner).unwrap() + 1, e.session().track_index(kick.id).unwrap());

        e.execute("track.delete", &json!({"tracks": [inner.0]})).unwrap();
        let kick = e.session().track_by_name("Kick").unwrap();
        assert_eq!(kick.folder, None);
        assert_eq!(kick.mixer.output, Route::Main);
        assert!(e.session().bus(inner_bus).is_none(), "the deleted folder's owned bus must be removed");
        assert!(e.session().bus(outer_bus).is_some(), "the surviving parent folder's bus must remain");
    }

    #[test]
    fn deleting_a_folder_keeps_a_bus_other_tracks_still_use() {
        let mut e = crate::demo::demo_engine();
        // #914: the demo session's Verb bus is shared: an aux takes it as its input
        // and several tracks send to it. Point a new folder's input at it, the way
        // `track.input` or a session file can, then delete the folder.
        let verb = e.session().bus_by_name("Verb").unwrap().id;
        let folder = e.execute("track.new", &json!({"kind": "folder", "name": "Shared"})).unwrap();
        let folder = TrackId(folder["tracks"][0].as_u64().unwrap());
        e.execute("track.input", &json!({"tracks": [folder.0], "input": "Verb"})).unwrap();
        assert_eq!(e.session().track(folder).unwrap().mixer.input, Route::Bus(verb));
        e.execute("track.delete", &json!({"tracks": [folder.0]})).unwrap();
        assert!(e.session().track(folder).is_none(), "the folder itself is deleted");
        assert!(e.session().bus(verb).is_some(), "a bus other tracks route through must survive");
        let aux = e.session().track_by_name("Verb").unwrap();
        assert_eq!(aux.mixer.input, Route::Bus(verb), "the aux input must keep the bus");
        let snare = e.session().track_by_name("Snare").unwrap();
        assert!(snare.mixer.sends.iter().flatten().any(|send| send.target == Route::Bus(verb)), "sends to the shared bus must survive");
    }

    #[test]
    fn an_instrument_output_routes_to_a_track_input_only() {
        // #1549: `inst:<track>:<bus>` picks a multi-out instrument's auxiliary output as an
        // aux, folder or audio-track input; it is rejected as an output or send target.
        let mut e = crate::demo::demo_engine();
        let inst = e.execute("track.new", &json!({"kind": "instrument", "name": "Kit"})).unwrap();
        let inst = TrackId(inst["tracks"][0].as_u64().unwrap());
        let aux = e.execute("track.new", &json!({"kind": "aux", "name": "KickAux"})).unwrap();
        let aux = TrackId(aux["tracks"][0].as_u64().unwrap());

        e.execute("track.input", &json!({"tracks": [aux.0], "input": format!("inst:{}:1", inst.0)})).unwrap();
        assert_eq!(e.session().track(aux).unwrap().mixer.input, Route::Instrument { track: inst, bus: 1 });
        // The source can be named instead of numbered.
        e.execute("track.input", &json!({"tracks": [aux.0], "input": "inst:Kit:2"})).unwrap();
        assert_eq!(e.session().track(aux).unwrap().mixer.input, Route::Instrument { track: inst, bus: 2 });

        // An audio track takes it too: it monitors or records that output.
        let kick = e.session().track_by_name("Kick").unwrap().id;
        e.execute("track.input", &json!({"tracks": [kick.0], "input": format!("inst:{}:1", inst.0)})).unwrap();
        assert_eq!(e.session().track(kick).unwrap().mixer.input, Route::Instrument { track: inst, bus: 1 });

        assert!(e.execute("track.output", &json!({"tracks": [aux.0], "output": format!("inst:{}:1", inst.0)})).is_err());
        assert!(e.execute("track.input", &json!({"tracks": [aux.0], "input": "inst:nosuch:1"})).is_err());
        assert!(e.execute("track.input", &json!({"tracks": [aux.0], "input": "inst:Kick:1"})).is_err(), "Kick has no instrument");

        // The prefix is read in any case, and makes no bus of that name.
        let busses = e.session().busses.len();
        e.execute("track.input", &json!({"tracks": [aux.0], "input": "Inst:Kit:1"})).unwrap();
        assert_eq!(e.session().track(aux).unwrap().mixer.input, Route::Instrument { track: inst, bus: 1 });
        assert_eq!(e.session().busses.len(), busses);

        e.execute("track.delete", &json!({"tracks": [inst.0]})).unwrap();
        assert_eq!(e.session().track(aux).unwrap().mixer.input, Route::None, "its instrument is gone");
        assert_eq!(e.session().track(kick).unwrap().mixer.input, Route::None);
        assert!(e.undo());
        assert_eq!(e.session().track(aux).unwrap().mixer.input, Route::Instrument { track: inst, bus: 1 });
    }

    #[test]
    fn heights_take_points_and_step_through_the_presets() {
        let mut e = crate::demo::demo_engine();
        let height = |e: &Engine, name: &str| e.session().track_by_name(name).map(|t| t.height);
        e.execute("track.height", &json!({"tracks": ["Kick"], "height": 57})).unwrap();
        assert_eq!(height(&e, "Kick"), Some(TrackHeight::Custom(57)));
        e.execute("track.height_up", &json!({"tracks": ["Kick", "Snare"]})).unwrap();
        assert_eq!((height(&e, "Kick"), height(&e, "Snare")), (Some(TrackHeight::Medium), Some(TrackHeight::Large)));
        e.execute("track.height", &json!({"tracks": ["Kick"], "height": "extreme"})).unwrap();
        let steps = e.undo_history().len();
        assert_eq!(e.execute("track.height_up", &json!({"tracks": ["Kick"]})).unwrap()["changed"], 0);
        assert_eq!(e.undo_history().len(), steps);
        e.execute("track.height_down", &json!({"tracks": ["Kick"]})).unwrap();
        assert_eq!(height(&e, "Kick"), Some(TrackHeight::Jumbo));
        e.execute("track.height", &json!({"tracks": ["Kick"], "height": 631, "fit": true})).unwrap();
        assert_eq!(height(&e, "Kick"), Some(TrackHeight::Fit(631)));
        assert!(e.execute("track.height", &json!({"tracks": ["Kick"], "height": "large", "fit": true})).is_err());
        e.execute("track.height_down", &json!({"tracks": ["Kick"]})).unwrap();
        assert_eq!(height(&e, "Kick"), Some(TrackHeight::Extreme));
    }

    #[test]
    fn vca_null_clears_the_assignment() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Member"})).unwrap();
        e.execute("track.new", &json!({"kind": "vca", "name": "Master"})).unwrap();
        let (member, master) = (e.session().tracks[0].id, e.session().tracks[1].id);
        let vca = |e: &Engine| e.session().track(member).unwrap().mixer.vca;
        e.execute("track.vca", &json!({"tracks": [member.0], "vca": master.0})).unwrap();
        assert_eq!(vca(&e), Some(master.0));
        // #237: null is documented as "no VCA"; anything else that is not a VCA is still an error.
        for invalid in [json!(true), json!(999), json!("Missing"), json!(member.0)] {
            assert!(e.execute("track.vca", &json!({"tracks": [member.0], "vca": invalid})).is_err());
            assert_eq!(vca(&e), Some(master.0));
        }
        e.execute("track.vca", &json!({"tracks": [member.0], "vca": null})).unwrap();
        assert_eq!(vca(&e), None);
        assert!(e.undo());
        assert_eq!(vca(&e), Some(master.0));
    }

    #[test]
    fn new_instrument_track_validates_the_instrument_id() {
        let mut e = Engine::default();
        assert!(e.execute("track.new", &json!({"kind": "instrument", "instrument": "no.such.plugin"})).is_err());
        assert_eq!(e.session().tracks.len(), 0);
        assert!(e.execute("track.new", &json!({"kind": "instrument", "instrument": "eq_7band"})).is_err());
        assert_eq!(e.session().tracks.len(), 0);
        // An explicit non-string is malformed, not a request for the default.
        assert!(e.execute("track.new", &json!({"kind": "instrument", "instrument": 42})).is_err());
        assert_eq!(e.session().tracks.len(), 0);
        // In a batch, a malformed second row rolls the first row back too.
        let batch = json!({"rows": [
            {"kind": "instrument", "instrument": "drum_synth"},
            {"kind": "instrument", "instrument": 42},
        ]});
        assert!(e.execute("track.new", &batch).is_err());
        assert_eq!(e.session().tracks.len(), 0);
        // Omitted still asks for the default instrument.
        let r = e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let id = TrackId(r["tracks"][0].as_u64().unwrap());
        assert_eq!(e.session().track(id).unwrap().instrument.as_ref().unwrap().plugin, "subtractive_synth");
        let r = e.execute("track.new", &json!({"kind": "instrument", "instrument": "drum_synth"})).unwrap();
        let id = TrackId(r["tracks"][0].as_u64().unwrap());
        assert_eq!(e.session().track(id).unwrap().instrument.as_ref().unwrap().plugin, "drum_synth");
    }

    /// #1991: Cmd+Shift+G suspends every group at once; pressed again, it brings back exactly the groups
    /// that were active.
    #[test]
    fn suspend_all_groups_restores_the_groups_it_turned_off() {
        let mut e = crate::demo::demo_engine();
        let drums = e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
        e.execute("track.group", &json!({"tracks": ["Bass", "Pad"], "name": "Low"})).unwrap();
        e.execute("track.group", &json!({"tracks": ["Hats"], "name": "Hats"})).unwrap();
        e.execute("track.group_toggle", &json!({"group": drums})).unwrap();
        let active = |e: &Engine| e.session().groups.iter().map(|g| g.active).collect::<Vec<_>>();
        assert_eq!(active(&e), [false, true, true]);
        let spec = crate::cmd::command_specs().iter().find(|c| c.id == "track.group_suspend_all");
        assert_eq!(spec.and_then(|c| c.shortcut), Some("Cmd+Shift+G"));

        let r = e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!((r["suspended"].as_bool(), active(&e)), (Some(true), vec![false, false, false]));
        // Suspended groups no longer link edits: selecting Bass leaves Pad out.
        e.execute("edit.select", &json!({"tracks": ["Bass"]})).unwrap();
        assert_eq!(e.session().edit.selected_tracks, [e.session().track_by_name("Bass").unwrap().id]);

        let r = e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!(r["suspended"].as_bool(), Some(false));
        assert_eq!(active(&e), [false, true, true], "Drums was off before the suspension and stays off");
        assert!(e.session().edit.flags.iter().all(|f| !f.starts_with("groups_suspended")), "{:?}", e.session().edit.flags);
        assert!(e.undo());
        assert_eq!(active(&e), [false, false, false], "one undo step per press");
        assert!(e.undo());
        assert_eq!(active(&e), [false, true, true]);

        // An explicit value sets rather than toggles, and a repeat changes nothing.
        e.execute("track.group_suspend_all", &json!({"suspend": true})).unwrap();
        e.execute("track.group_suspend_all", &json!({"suspend": true})).unwrap();
        e.execute("track.group_suspend_all", &json!({"suspend": false})).unwrap();
        e.execute("track.group_suspend_all", &json!({"suspend": false})).unwrap();
        assert_eq!(active(&e), [false, true, true]);
        assert!(e.execute("track.group_suspend_all", &json!({"suspend": "yes"})).is_err());
    }

    /// #1991: Reset Edit Settings while the groups are suspended keeps what the next press brings back.
    #[test]
    fn reset_edit_settings_keeps_the_groups_a_suspension_will_bring_back() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
        e.execute("track.group", &json!({"tracks": ["Bass", "Pad"], "name": "Low"})).unwrap();
        let active = |e: &Engine| e.session().groups.iter().map(|g| g.active).collect::<Vec<_>>();
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!(active(&e), [false, false]);
        e.execute("setup.reset_edit_state", &json!({})).unwrap();
        let r = e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!(r["suspended"].as_bool(), Some(false), "the reset leaves the groups suspended");
        assert_eq!(active(&e), [true, true]);
    }

    /// #1991: a copy made during a suspension comes back with its source; a copy of a group that was off stays off.
    #[test]
    fn a_group_duplicated_during_a_suspension_resumes_as_its_source_does() {
        let mut e = crate::demo::demo_engine();
        let on = e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "On"})).unwrap()["group"].clone();
        let off = e.execute("track.group", &json!({"tracks": ["Bass", "Pad"], "name": "Off"})).unwrap()["group"].clone();
        e.execute("track.group_toggle", &json!({"group": off})).unwrap();
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        for g in [on, off] {
            e.execute("track.group_duplicate", &json!({"group": g})).unwrap();
        }
        let active = |e: &Engine| e.session().groups.iter().map(|g| g.active).collect::<Vec<_>>();
        assert_eq!(active(&e), [false; 4]);
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!(active(&e), [true, false, true, false]);
    }

    /// #1991: asking for the state the groups are already in changes nothing, so it adds no undo step.
    #[test]
    fn repeating_the_current_suspension_state_adds_no_undo_step() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
        let active = |e: &Engine| e.session().groups.iter().map(|g| g.active).collect::<Vec<_>>();
        e.execute("track.group_suspend_all", &json!({"suspend": false})).unwrap();
        e.execute("track.group_suspend_all", &json!({"suspend": true})).unwrap();
        e.execute("track.group_suspend_all", &json!({"suspend": true})).unwrap();
        assert!(e.undo());
        assert_eq!(active(&e), [true], "the one undo step left is the suspension itself");
        assert!(e.undo());
        assert!(e.session().groups.is_empty(), "the step before is the group's creation: the repeats recorded nothing");
    }

    /// #1991: resuming brings back the groups the suspension turned off and leaves alone a group the
    /// user switched on meanwhile.
    #[test]
    fn resuming_keeps_a_group_turned_on_during_the_suspension() {
        let mut e = crate::demo::demo_engine();
        let drums = e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
        e.execute("track.group", &json!({"tracks": ["Bass", "Pad"], "name": "Low"})).unwrap();
        e.execute("track.group_toggle", &json!({"group": drums})).unwrap();
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        e.execute("track.group_toggle", &json!({"group": drums})).unwrap();
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!(e.session().groups.iter().map(|g| g.active).collect::<Vec<_>>(), [true, true]);
    }

    /// #4020: a group the suspension turned off, and the user then switched on and off again, stays off. One undo brings
    /// back both the group and what resuming does with it.
    #[test]
    fn resuming_leaves_a_group_off_that_was_switched_on_and_off_during_the_suspension() {
        let mut e = crate::demo::demo_engine();
        let drums = e.execute("track.group", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap()["group"].clone();
        e.execute("track.group", &json!({"tracks": ["Bass", "Pad"], "name": "Low"})).unwrap();
        let active = |e: &Engine| e.session().groups.iter().map(|g| g.active).collect::<Vec<_>>();
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        for on in [true, false] {
            assert_eq!(e.execute("track.group_toggle", &json!({"group": drums})).unwrap()["active"], on);
        }
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!(active(&e), [false, true]);
        // Back to before the group was touched: the resume, the click off and the click on.
        for _ in 0..3 {
            assert!(e.undo());
        }
        assert_eq!(active(&e), [false, false]);
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert_eq!(active(&e), [true, true]);
    }

    /// Chosen playlists go from any tracks in one undo step, the active ones stay active, and a list that no longer
    /// matches the session deletes nothing (#1974).
    #[test]
    fn delete_unused_playlists_takes_only_the_ones_listed() {
        let mut e = Engine::default();
        for name in ["A", "B"] {
            e.execute("track.new", &json!({"kind": "audio", "name": name})).unwrap();
            for _ in 0..3 {
                e.execute("track.playlist_new", &json!({"track": name})).unwrap();
            }
        }
        let names = |e: &Engine, t: &str| e.session().track_by_name(t).unwrap().playlists.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        let active = |e: &Engine, t: &str| e.session().track_by_name(t).and_then(|t| t.playlists.get(t.active_playlist).map(|p| p.name.clone()));
        e.execute("track.playlist_select", &json!({"track": "A", "index": 2})).unwrap();
        let (a, b, playing) = (names(&e, "A"), names(&e, "B"), active(&e, "A"));
        let row = |t: &str, i: usize, name: &str| json!({"track": t, "index": i, "name": name});

        for bad in [row("A", 2, &a[2]), row("A", 0, "renamed"), row("A", 9, "x")] {
            let steps = e.undo_history().len();
            assert!(e.execute("track.playlist_delete_unused", &json!({"playlists": [row("B", 0, &b[0]), bad]})).is_err());
            assert_eq!((names(&e, "A"), names(&e, "B"), e.undo_history().len()), (a.clone(), b.clone(), steps), "nothing was deleted");
        }

        assert!(e.execute("track.playlist_delete_unused", &json!({"track": "A", "playlists": null})).is_err(), "a list, or none given");

        // Playlist 1 of A is its target for moved clips.
        e.execute("track.designate_target_playlist", &json!({"tracks": ["A"], "index": 1})).unwrap();
        // The order given, and a playlist given twice, make no difference.
        let list = json!({"playlists": [row("A", 0, &a[0]), row("A", 3, &a[3]), row("B", 1, &b[1]), row("A", 0, &a[0])]});
        assert_eq!(e.execute("track.playlist_delete_unused", &list).unwrap()["deleted"], 3);
        assert_eq!(names(&e, "A"), [a[1].clone(), a[2].clone()]);
        assert_eq!(names(&e, "B"), [b[0].clone(), b[2].clone(), b[3].clone()]);
        assert_eq!(active(&e, "A"), playing, "the track still plays the same playlist");
        let target = |e: &Engine| crate::cmd::more_util::target_playlist(e.session(), e.session().track_by_name("A").unwrap().id);
        assert_eq!(target(&e), Some(0), "the target is still the same playlist");
        assert!(e.undo());
        assert_eq!((names(&e, "A"), names(&e, "B")), (a, b), "one undo brings them all back");

        assert_eq!(e.execute("track.playlist_delete_unused", &json!({"track": "A"})).unwrap()["deleted"], 3);
        assert_eq!(target(&e), None, "a deleted playlist is no target");
        assert_eq!((names(&e, "A").len(), names(&e, "B").len()), (1, 4), "without a list, the track's own");
    }

    /// Undo gives the number of a copied or imported track free, and the next one gets it. The player tells their
    /// plugins apart by the generation.
    #[test]
    fn the_plugins_of_a_copied_track_are_not_those_of_a_copy_that_was_undone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        for name in ["X", "Y"] {
            e.execute("track.new", &json!({"name": name, "format": "stereo"})).unwrap();
            e.execute("mix.insert", &json!({"track": name, "slot": "a", "plugin": "gain"})).unwrap();
        }
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        for (command, x, y) in [
            ("track.duplicate", json!({"tracks": ["X"]}), json!({"tracks": ["Y"]})),
            ("file.import_session_data", json!({"path": path, "tracks": ["X"]}), json!({"path": path, "tracks": ["Y"]})),
        ] {
            let [first, second] = [x, y].map(|p| {
                let track = TrackId(e.execute(command, &p).unwrap()["tracks"][0].as_u64().unwrap());
                let generation = e.state_generation(track, 0);
                e.execute("edit.undo", &json!({})).unwrap();
                (track, generation)
            });
            assert_eq!(first.0, second.0, "{command}: the same number");
            assert_ne!(first.1, second.1, "{command}: another plugin");
        }
    }

    /// The same for the instrument a new track comes with.
    #[test]
    fn the_instrument_of_a_new_track_is_not_that_of_a_track_that_was_undone() {
        let mut e = Engine::default();
        let [first, second] = [(); 2].map(|()| {
            let made = e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
            let track = TrackId(made["tracks"][0].as_u64().unwrap());
            let generation = e.state_generation(track, soundcraft_mix::INSTRUMENT_SLOT);
            e.execute("edit.undo", &json!({})).unwrap();
            (track, generation)
        });
        assert_eq!(first.0, second.0, "the same number");
        assert_ne!(first.1, second.1, "another instrument");
    }

    #[test]
    fn a_new_playlist_never_gets_the_name_of_another_one() {
        for (add, range) in [
            ("track.playlist_new", json!({})),
            ("track.playlist_duplicate", json!({})),
            ("edit.copy_to_new_playlist", json!({"start": 0, "end": 100})),
            ("edit.move_to_new_playlist", json!({"start": 0, "end": 100})),
        ] {
            let mut e = Engine::default();
            e.execute("track.new", &json!({"kind": "audio", "name": "A"})).unwrap();
            for _ in 0..3 {
                e.execute("track.playlist_new", &json!({})).unwrap();
            }
            // With an earlier playlist gone, the count is the number of the last one.
            e.execute("track.playlist_delete_unused", &json!({"playlists": [{"track": "A", "index": 0}]})).unwrap();
            e.execute(add, &range).unwrap();
            let names: Vec<_> = e.session().tracks[0].playlists.iter().map(|p| p.name.clone()).collect();
            assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(), 4, "{add}: {names:?}");
        }
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;

    fn new(e: &mut Engine, name: &str, format: &str) -> u64 {
        e.execute("track.new", &json!({"name": name, "format": format})).unwrap()["tracks"][0].as_u64().unwrap()
    }

    fn input(e: &Engine, id: u64) -> Route {
        e.session().track(soundcraft_model::TrackId(id)).unwrap().mixer.input.clone()
    }

    #[test]
    fn cascading_inputs_follow_each_tracks_channel_count_in_one_undo_step() {
        let mut e = Engine::default();
        let (vox, gtr, bass) = (new(&mut e, "Vox", "mono"), new(&mut e, "Gtr", "stereo"), new(&mut e, "Bass", "mono"));
        let before = [vox, gtr, bass].map(|t| input(&e, t));
        let out = e.execute("track.input", &json!({"tracks": [vox, gtr, bass], "input": "In 3", "cascade": true})).unwrap();
        assert_eq!(out["tracks"].as_array().map(Vec::len), Some(3));
        assert_eq!(out["input"], json!(Route::Hardware("In 3".into())), "`input` is a route, as without cascade");
        assert_eq!(input(&e, vox), Route::Hardware("In 3".into()));
        assert_eq!(input(&e, gtr), Route::Hardware("In 4-5".into()), "a stereo track takes two channels");
        assert_eq!(input(&e, bass), Route::Hardware("In 6".into()));
        assert!(e.undo());
        assert_eq!([vox, gtr, bass].map(|t| input(&e, t)), before, "one step undoes all three");
    }

    #[test]
    fn cascade_needs_a_hardware_input_and_survives_hostile_numbers() {
        let mut e = Engine::default();
        let (a, b) = (new(&mut e, "A", "mono"), new(&mut e, "B", "stereo"));
        let busses = e.session().busses.len();
        assert!(e.execute("track.input", &json!({"tracks": [a, b], "input": "Verb", "cascade": true})).is_err(), "a bus has no next channel");
        assert_eq!(e.session().busses.len(), busses, "and the refused cascade made no bus");
        assert!(e.execute("track.input", &json!({"tracks": [a, b], "input": "none", "cascade": true})).is_err());
        assert!(e.execute("track.output", &json!({"tracks": [a, b], "output": "main", "cascade": true})).is_err(), "outputs don't cascade");
        // A start past the last one is refused, not moved: the first track gets what was asked or nothing changes.
        let before = [a, b].map(|t| input(&e, t));
        for start in ["In 1025", "In 1500", "In 999999999", "In 1025-1026"] {
            assert!(e.execute("track.input", &json!({"tracks": [a, b], "input": start, "cascade": true})).is_err(), "{start}");
            assert_eq!([a, b].map(|t| input(&e, t)), before, "{start} changed nothing");
        }
        e.execute("track.input", &json!({"tracks": [a, b], "input": "In 1024", "cascade": true})).unwrap();
        assert_eq!(input(&e, a), Route::Hardware("In 1024".into()));
        assert_eq!(input(&e, b), Route::Hardware("In 1025-1026".into()), "the last start counts up past it");
        e.execute("track.input", &json!({"tracks": [a, b], "input": " in 0 ", "cascade": true})).unwrap();
        assert_eq!(input(&e, a), Route::Hardware("In 1".into()));
        assert_eq!(input(&e, b), Route::Hardware("In 2-3".into()));
        for (name, first) in [
            ("In 7-8", Some(7)),
            ("Input", None),
            ("In ", None),
            ("3", None),
            ("2 Mic", None),
            ("In In 3", None),
            ("In 99999999999999999999999", None),
        ] {
            assert_eq!(crate::no_input::first_input_channel(name), first, "{name}");
        }
        let before = input(&e, a);
        for loose in [json!("true"), json!(1), json!(null)] {
            assert!(e.execute("track.input", &json!({"tracks": [a, b], "input": "In 3", "cascade": loose})).is_err(), "{loose}");
        }
        assert_eq!(input(&e, a), before, "a malformed `cascade` changes nothing");
    }
}
