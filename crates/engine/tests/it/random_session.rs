//! Long random sessions: hundreds of commands on the demo song, with takes and imports among them, then
//! Save, reopen, Undo and Redo.
//!
//! Every run comes from its seed. A failure names the seed and the shortest list of commands that still
//! shows it. `SOUNDCRAFT_RANDOM_SEEDS=100..200 SOUNDCRAFT_RANDOM_STEPS=300` tries others.

use serde_json::{Value, json};
use soundcraft_engine::{Engine, EngineError, io};
use soundcraft_model::{ClipContent, Session, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

mod takes;

/// SplitMix64.
#[derive(Clone)]
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n.max(1) as u64).unwrap_or(0)
    }
    fn int(&mut self, low: i64, high: i64) -> i64 {
        low + i64::try_from(self.next() % u64::try_from(high - low + 1).unwrap_or(1)).unwrap_or(0)
    }
    /// A round number: values people type, which also read well in a report.
    fn real(&mut self, low: f64, high: f64) -> f64 {
        ((low + (high - low) * self.int(0, 1000) as f64 / 1000.0) * 100.0).round() / 100.0
    }
    fn yes(&mut self) -> bool {
        self.next().is_multiple_of(2)
    }
    fn of<T: Clone>(&mut self, all: &[T]) -> Option<T> {
        if all.is_empty() { None } else { Some(all[self.below(all.len())].clone()) }
    }
}

/// Commands that take no parameters, or work on the selection when they get none.
const PLAIN: &[&str] = &[
    "edit.cut",
    "edit.copy",
    "edit.paste",
    "edit.clear",
    "edit.duplicate",
    "edit.insert_silence",
    "edit.separate",
    "edit.heal",
    "edit.trim_to_selection",
    "edit.trim_start_to_insertion",
    "edit.trim_end_to_insertion",
    "edit.trim_to_file_start",
    "edit.trim_to_file_end",
    "edit.trim_to_file_boundaries",
    "edit.trim_to_fill_selection",
    "edit.mute_clips",
    "edit.invert_clip_mute",
    "edit.copy_to_new_playlist",
    "edit.strip_silence",
    "edit.fades_create",
    "edit.fades_delete",
    "edit.fade_to_start",
    "edit.fade_to_end",
    "edit.consolidate",
    "edit.cut_all_automation",
    "edit.clear_all_automation",
    "edit.cut_pan_automation",
    "edit.cut_plugin_automation",
    "edit.copy_all_automation",
    "edit.copy_clip_gain",
    "edit.cut_clip_gain",
    "edit.clear_clip_gain",
    "edit.paste_clip_gain",
    "edit.copy_clip_effects",
    "edit.cut_clip_effects",
    "edit.paste_clip_effects",
    "edit.paste_merge_midi",
    "edit.paste_merge_markers",
    "edit.paste_repeat_to_fill",
    "edit.duplicate_extend",
    "edit.snap_next",
    "edit.snap_previous",
    "edit.space_clips",
    "edit.copy_to_target_playlist",
    "edit.copy_to_duplicate_playlist",
    "edit.move_to_target_playlist",
    "edit.move_to_new_playlist",
    "edit.move_to_duplicate_playlist",
    "edit.move_clips_up",
    "edit.move_clips_down",
    "edit.separate_on_grid",
    "edit.separate_at_transients",
    "edit.automation_coalesce_volume_to_clip_gain",
    "edit.automation_coalesce_clip_gain_to_volume",
    "edit.automation_trim_to_all",
    "edit.automation_glide_to_all",
    "edit.tce_to_timeline",
    "edit.select_all",
    "track.duplicate",
    "track.delete",
    "track.split_into_mono",
    "track.make_inactive",
    "track.move_to_new_folder",
    "track.remove_from_folder",
    "track.bypass_inserts",
    "track.mute_sends",
    "track.playlist_new",
    "track.playlist_duplicate",
    "track.playlist_delete_unused",
    "track.commit",
    "track.freeze",
    "track.group",
    "track.groups_delete_active",
    "track.group_suspend_all",
    "track.extract_midi",
    "track.coalesce_trim",
    "track.coalesce_vca",
    "track.designate_target_playlist",
    "track.show_target_playlist",
    "track.toggle_recent_playlist",
    "track.write_midi_rtp",
    "track.convert_aux_to_folder",
    "track.create_click",
    "clip.edit_lock",
    "clip.time_lock",
    "clip.group",
    "clip.ungroup",
    "clip.ungroup_all",
    "clip.regroup",
    "clip.gain_nudge_up",
    "clip.gain_render",
    "clip.gain_bypass",
    "clip.identify_sync_point",
    "clip.remove_sync_point",
    "clip.quantize_to_grid",
    "clip.remove_warp",
    "clip.capture",
    "clip.effects_bypass",
    "clip.effects_render",
    "clip.conform_to_tempo",
    "clip.remove_pitch_shift",
    "clip.auto_rename",
    "event.cut_time",
    "event.remove_duplicate_notes",
    "event.restore_performance",
    "event.flatten_performance",
    "event.renumber_bars",
    "event.beat_detective",
    "event.identify_beat",
    "event.extract_chords",
    "midi.new_clip",
    "mix.clear_solos",
    "mix.clear_mutes",
    "automation.thin",
    "automation.thin_all",
    "automation.write_to_current",
    "automation.volume_to_clip_gain",
    "automation.clip_gain_to_volume",
];

/// Commands with parameters of their own.
const MADE: &[&str] = &[
    "edit.repeat",
    "edit.shift",
    "edit.nudge",
    "edit.mode",
    "edit.move_clips",
    "edit.trim_clip",
    "edit.fades_create",
    "edit.paste_to_current_automation",
    "track.new",
    "track.change_width",
    "track.rename",
    "track.move",
    "track.move_to_folder",
    "track.vca",
    "track.playlist_select",
    "track.playlist_promote",
    "track.output",
    "track.input",
    "track.timebase",
    "track.elastic",
    "track.route_to_track",
    "track.group",
    "track.group_modify",
    "track.group_duplicate",
    "track.ungroup",
    "track.group_toggle",
    "track.mute_send",
    "track.trim_automation_write",
    "track.color",
    "clip.loop",
    "clip.unloop",
    "clip.gain",
    "clip.gain_point",
    "clip.rename",
    "clip.color",
    "clip.rating",
    "clip.elastic_properties",
    "clip.effects_set",
    "clip.place_source",
    "event.tempo",
    "event.tempo_remove",
    "event.tempo_move",
    "event.meter",
    "event.tempo_scale",
    "event.tempo_constant",
    "event.insert_time",
    "event.quantize",
    "event.transpose",
    "event.change_velocity",
    "event.change_duration",
    "event.add_key_change",
    "event.move_song_start",
    "event.tempo_linear",
    "event.tempo_parabolic",
    "event.tempo_s_curve",
    "event.tempo_stretch",
    "event.select_split_notes",
    "event.step_input",
    "event.midi_rtp",
    "event.midi_track_offsets",
    "markers.add",
    "markers.delete",
    "markers.edit",
    "mix.volume",
    "mix.pan",
    "mix.mute",
    "mix.solo",
    "mix.solo_safe",
    "mix.record_safe",
    "mix.phase_invert",
    "mix.trim",
    "mix.automation_mode",
    "mix.insert",
    "mix.insert_remove",
    "mix.insert_bypass",
    "mix.insert_active",
    "mix.insert_param",
    "mix.insert_move",
    "mix.insert_transfer",
    "mix.send",
    "mix.send_remove",
    "mix.send_level",
    "mix.send_transfer",
    "mix.new_bus",
    "automation.set_point",
    "automation.write_range",
    "automation.clear",
    "automation.remove_point",
    "automation.copy_to_send",
    "audiosuite.process",
    "midi.note_add",
    "midi.note_edit",
    "midi.note_delete",
    "midi.notes_move",
    "midi.notes_split",
    "midi.notes_join",
    "midi.notes_velocity",
    "midi.range_delete",
    "midi.range_insert",
    "midi.notes_duplicate",
    "midi.notes_fix_overlaps",
    "midi.notes_set",
    "midi.step_set",
    "midi.step_fill",
    "midi.step_randomize",
    "midi.notes_copy",
    "midi.notes_cut",
    "midi.notes_paste",
    "setup.io",
];

const PLUGINS: &[&str] = &[
    "eq_7band",
    "compressor",
    "mod_delay",
    "plate_reverb",
    "gain",
    "maximizer",
    "chorus",
    "saturator",
    "auto_pan",
    "drum_synth",
    "subtractive_synth",
];
const SHAPES: &[&str] = &["linear", "equal power", "s-curve", "exponential", "logarithmic"];

/// One command, chosen when it runs: which tracks and clips there are depends on the ones before it.
#[derive(Clone, Copy)]
struct Step(u64);

/// Somewhere in the song: often at a clip's edge, where edits meet.
fn place(d: &mut Dice, s: &Session) -> i64 {
    let edges: Vec<i64> = s.tracks.iter().flat_map(|t| t.clips()).flat_map(|c| [c.start, c.start + c.length]).collect();
    match d.below(4) {
        0 | 1 => d.of(&edges).unwrap_or(0).max(0),
        2 => d.int(0, 40) * 24_000,
        _ => d.int(0, 900_000),
    }
}

fn span(d: &mut Dice, s: &Session) -> (i64, i64) {
    let (a, b) = (place(d, s), place(d, s));
    if a == b { (a, a + d.int(1, 96_000)) } else { (a.min(b), a.max(b)) }
}

/// Something to work on: a stretch of one or two tracks, or a few clips.
fn selection(d: &mut Dice, s: &Session) -> Option<Value> {
    if d.yes() {
        let tracks: Vec<u64> = s.tracks.iter().map(|t| t.id.0).collect();
        let (start, end) = span(d, s);
        let mut on = vec![d.of(&tracks)?];
        if d.yes() {
            on.push(d.of(&tracks)?);
        }
        return Some(json!({"tracks": on, "start": start, "end": if d.below(5) == 0 { start } else { end }}));
    }
    // Some commands want several clips, others MIDI.
    let clips: Vec<_> = s.tracks.iter().flat_map(|t| t.clips()).collect();
    let midi: Vec<_> = clips.iter().filter(|c| matches!(c.content, ClipContent::Midi { .. })).copied().collect();
    let from = if d.below(3) == 0 && !midi.is_empty() { &midi } else { &clips };
    let first = d.below(from.len());
    Some(json!({"clips": from.iter().skip(first).take(d.below(3) + 1).map(|c| c.id.0).collect::<Vec<_>>()}))
}

fn command(step: Step, s: &Session) -> Option<(&'static str, Value)> {
    let d = &mut Dice(step.0);
    let tracks: Vec<u64> = s.tracks.iter().map(|t| t.id.0).collect();
    let clips: Vec<_> = s.tracks.iter().flat_map(|t| t.clips().iter().map(move |c| (t, c))).collect();
    let kind = d.below(10);
    if kind < 3 {
        return Some(("edit.select", selection(d, s)?));
    }
    if kind < 6 {
        return Some((d.of(PLAIN)?, json!({})));
    }
    let id = d.of(MADE)?;
    let track = d.of(&tracks)?;
    let t = s.tracks.iter().find(|t| t.id.0 == track)?;
    let (at, clip) = (place(d, s), d.of(&clips).map(|(_, c)| c.id.0));
    let (start, end) = span(d, s);
    // Mostly a slot that holds something.
    let slot = |d: &mut Dice, used: Vec<bool>| {
        let used: Vec<usize> = (0..used.len()).filter(|&i| used[i]).collect();
        if d.below(5) == 0 { d.below(4) } else { d.of(&used).unwrap_or(0) }
    };
    let insert = slot(d, t.mixer.inserts.iter().map(Option::is_some).collect());
    let send = slot(d, t.mixer.sends.iter().map(Option::is_some).collect());
    let of_kind = |d: &mut Dice, kind: TrackKind| {
        let these: Vec<u64> = s.tracks.iter().filter(|t| t.kind == kind).map(|t| t.id.0).collect();
        d.of(&these)
    };
    let midi = clips.iter().filter(|(_, c)| matches!(c.content, ClipContent::Midi { .. })).map(|(_, c)| c.id.0).collect::<Vec<_>>();
    let note = |d: &mut Dice| json!([d.below(6)]);
    let marker = |d: &mut Dice| d.of(&s.markers).map(|m| m.number);
    let group = |d: &mut Dice| d.of(&s.groups).map(|g| g.id.0);
    let lane = |d: &mut Dice| d.of(&["volume", "pan", "mute", "send_a_level", "send_b_level", "plugin:a:0", "plugin:a:1", "plugin:b:0"]);
    let change = |d: &mut Dice| {
        let changes: Vec<i64> = s.tempo.tempos().iter().map(|t| s.tempo.tick_to_samples(t.tick, s.sample_rate)).filter(|at| *at > 0).collect();
        d.of(&changes).unwrap_or(0)
    };
    let bus = |d: &mut Dice| d.of(&s.busses).map(|b| b.name.clone());
    Some((
        id,
        match id {
            "edit.repeat" => json!({"count": d.int(1, 4)}),
            "edit.shift" => json!({"by": d.int(-48_000, 48_000)}),
            "edit.nudge" => json!({"direction": if d.yes() { 1 } else { -1 }, "count": d.int(1, 5)}),
            "edit.mode" => json!({"mode": d.of(&["slip", "shuffle", "grid", "spot", "slip"])}),
            "edit.move_clips" => json!({"clips": [clip?], "by": d.int(-96_000, 96_000), "copy": d.yes()}),
            "edit.trim_clip" => json!({"clip": clip?, "start": start, "end": end}),
            "edit.fades_create" => {
                json!({"clip": clip?, "side": if d.yes() { "in" } else { "out" }, "length": d.int(0, 30_000), "shape": d.of(SHAPES)})
            }
            "edit.paste_to_current_automation" => json!({"param": lane(d)}),
            "track.new" => {
                json!({"kind": d.of(&["audio", "audio", "aux", "midi", "instrument", "vca", "folder"]), "format": d.of(&["mono", "stereo", "5.1"])})
            }
            "track.change_width" => json!({"tracks": [track], "format": d.of(&["mono", "stereo", "5.1"])}),
            "track.rename" => json!({"track": track, "name": format!("Track {}", d.below(5))}),
            "track.move" => json!({"track": track, "to": d.below(tracks.len())}),
            "track.move_to_folder" => json!({"tracks": [track], "folder": of_kind(d, TrackKind::Folder)?}),
            "track.vca" => json!({"tracks": [track], "vca": of_kind(d, TrackKind::Vca)?}),
            "track.playlist_select" => json!({"track": track, "index": d.below(t.playlists.len())}),
            "track.playlist_promote" => json!({"track": track, "playlist": d.below(t.playlists.len()), "start": start, "end": end}),
            "track.output" => json!({"tracks": [track], "output": if d.yes() { "main".into() } else { bus(d)? }}),
            "track.input" => json!({"tracks": [track], "input": if d.yes() { "none".into() } else { bus(d)? }}),
            "track.timebase" => json!({"tracks": [track], "ticks": d.yes()}),
            "track.elastic" => json!({"tracks": [track], "algorithm": d.of(&["polyphonic", "rhythmic", "varispeed", "none"])}),
            "track.route_to_track" => json!({"track": track, "destination": d.of(&tracks), "slot": d.below(4), "level_db": d.real(-20.0, 0.0)}),
            "track.group" => json!({"tracks": [track, d.of(&tracks)], "edit": d.yes(), "mix": d.yes()}),
            "track.group_modify" => {
                json!({"group": group(d)?, "tracks": [track, d.of(&tracks)], "attributes": ["volume", "pan", "mute", "send_a_level"]})
            }
            "track.group_duplicate" | "track.ungroup" | "track.group_toggle" => json!({"group": group(d)?}),
            "track.mute_send" => json!({"track": track, "slot": send}),
            "track.trim_automation_write" => json!({"tracks": [track], "start": start, "end": end, "db": d.real(-6.0, 6.0)}),
            "track.color" => json!({"tracks": [track], "color": d.below(16)}),
            "clip.loop" => json!({"clips": [clip?], "count": d.int(2, 4)}),
            "clip.unloop" => json!({"clips": [clip?], "mode": d.of(&["remove", "flatten"])}),
            "clip.gain" => json!({"clips": [clip?], "db": d.real(-12.0, 6.0)}),
            "clip.gain_point" => {
                let (_, c) = d.of(&clips)?;
                json!({"clip": c.id.0, "at": c.start + d.int(0, c.length - 1), "db": d.real(-12.0, 6.0), "anchor": d.yes()})
            }
            "clip.rename" => json!({"clip": clip?, "name": format!("Clip {}", d.below(5))}),
            "clip.color" => json!({"clips": [clip?], "color": [d.below(256), 40, 90]}),
            "clip.rating" => json!({"clips": [clip?], "rating": d.below(6)}),
            "clip.elastic_properties" => json!({"clips": [clip?], "ratio": d.real(0.5, 2.0)}),
            "clip.effects_set" => json!({"clips": [clip?], "params": {"gain": d.real(-6.0, 6.0)}}),
            "clip.place_source" => json!({"source": d.of(&s.sources)?.id.0, "track": track, "at": at}),
            "event.tempo" => json!({"bpm": d.real(60.0, 180.0), "at": at}),
            "event.tempo_remove" => json!({"at": change(d)}),
            "event.tempo_move" => json!({"from": change(d), "to": at}),
            "event.meter" => json!({"numerator": d.int(2, 7), "denominator": d.of(&[4, 8]), "at": at}),
            "event.tempo_scale" => json!({"factor": d.real(0.5, 2.0), "start": start, "end": end}),
            "event.tempo_constant" => json!({"bpm": d.real(60.0, 180.0), "start": start, "end": end}),
            "event.insert_time" => json!({"start": start, "length": d.int(1, 96_000)}),
            "event.quantize" => json!({"grid": d.of(&["1/16", "1/8", "1/4"]), "strength": d.int(0, 100), "swing": d.int(0, 100)}),
            "event.transpose" => json!({"semitones": d.int(-12, 12)}),
            "event.change_velocity" => json!({"add": d.int(-40, 40)}),
            "event.change_duration" => json!({"scale": d.real(0.25, 2.0)}),
            "event.add_key_change" => json!({"key": d.of(&["C major", "A minor", "F# minor"]), "at": at}),
            "event.move_song_start" => json!({"to": d.int(0, 10) * 24_000}),
            "event.tempo_linear" | "event.tempo_parabolic" | "event.tempo_s_curve" => {
                json!({"start": start, "end": end, "start_bpm": d.real(60.0, 180.0), "end_bpm": d.real(60.0, 180.0), "resolution": "1/4"})
            }
            "event.tempo_stretch" => json!({"start": start, "end": end, "factor": d.real(0.5, 2.0)}),
            "event.select_split_notes" => json!({"pitch_from": 40, "pitch_to": 60, "action": "split"}),
            "event.step_input" => json!({"track": track, "pitch": d.int(30, 90), "duration": "1/8"}),
            "event.midi_rtp" => json!({"tracks": [track], "velocity": d.int(-30, 30), "transpose": d.int(-12, 12), "delay": d.int(0, 240)}),
            "event.midi_track_offsets" => json!({"track": track, "offset": d.int(-4800, 4800)}),
            "markers.add" => json!({"at": at, "ruler": d.int(1, 5), "color": [10, d.below(256), 90]}),
            "markers.delete" => json!({"number": marker(d)?}),
            "markers.edit" => json!({"number": marker(d)?, "at": at, "name": "Moved"}),
            "mix.volume" => json!({"tracks": [track], "db": d.real(-30.0, 6.0)}),
            "mix.pan" => json!({"tracks": [track], "pan": d.real(-1.0, 1.0), "index": d.below(2)}),
            "mix.mute" | "mix.solo" | "mix.solo_safe" | "mix.record_safe" | "mix.phase_invert" => json!({"tracks": [track]}),
            "mix.trim" => json!({"tracks": [track], "db": d.real(-12.0, 12.0)}),
            "mix.automation_mode" => json!({"tracks": [track], "mode": d.of(&["off", "read", "touch", "latch", "write"])}),
            "mix.insert" => json!({"track": track, "slot": d.below(4), "plugin": d.of(PLUGINS)}),
            "mix.insert_remove" | "mix.insert_bypass" | "mix.insert_active" => json!({"track": track, "slot": insert}),
            "mix.send_remove" => json!({"track": track, "slot": send}),
            "mix.insert_param" => json!({"track": track, "slot": insert, "param": d.below(6), "value": d.real(0.0, 1.0)}),
            "mix.insert_move" => json!({"track": track, "from": insert, "to": d.below(4)}),
            "mix.insert_transfer" | "mix.send_transfer" => {
                let slot = if id == "mix.insert_transfer" { insert } else { send };
                json!({"track": track, "slot": slot, "to_track": d.of(&tracks), "to_slot": d.below(4), "copy": d.yes()})
            }
            "mix.send" => json!({"track": track, "slot": d.below(4), "bus": bus(d)?, "level_db": d.real(-20.0, 0.0), "pre_fader": d.yes()}),
            "mix.send_level" => json!({"track": track, "slot": send, "db": d.real(-20.0, 0.0), "pan": d.real(-1.0, 1.0)}),
            "mix.new_bus" => json!({"name": format!("Bus {}", d.below(5)), "format": d.of(&["mono", "stereo"])}),
            "automation.set_point" => json!({"track": track, "param": lane(d), "at": at, "value": d.real(-1.0, 1.0)}),
            "automation.write_range" => json!({"track": track, "param": lane(d), "start": start, "end": end, "value": d.real(-1.0, 1.0)}),
            "automation.clear" => json!({"track": track, "param": lane(d)}),
            "automation.remove_point" => json!({"track": track, "param": lane(d), "at": at}),
            "automation.copy_to_send" => json!({"tracks": [track], "send": send}),
            "audiosuite.process" => json!({"process": d.of(&["normalize", "reverse", "invert", "gain", "time_stretch", "pitch_shift", "varispeed"])}),
            "setup.io" => {
                json!({"action": d.of(&["create_bus", "rename_bus", "delete_bus"]), "name": bus(d)?, "new_name": format!("Bus {}", d.below(5))})
            }
            "midi.note_add" => {
                json!({"clip": d.of(&midi)?, "pitch": d.int(30, 90), "start_ticks": d.int(0, 16) * 240, "length_ticks": d.int(1, 960)})
            }
            "midi.note_edit" => json!({"clip": d.of(&midi)?, "index": d.below(6), "pitch": d.int(30, 90), "start_ticks": d.int(0, 3840)}),
            "midi.note_delete" | "midi.notes_join" | "midi.notes_duplicate" | "midi.notes_copy" | "midi.notes_cut" => {
                json!({"clip": d.of(&midi)?, "indices": note(d)})
            }
            "midi.notes_move" => {
                json!({"clip": d.of(&midi)?, "indices": note(d), "ticks": d.int(-480, 480), "semitones": d.int(-5, 5), "copy": d.yes()})
            }
            "midi.notes_split" => json!({"clip": d.of(&midi)?, "indices": note(d), "grid_ticks": 120}),
            "midi.notes_velocity" => json!({"clip": d.of(&midi)?, "indices": note(d), "set": d.int(1, 127)}),
            "midi.notes_set" => json!({"clip": d.of(&midi)?, "indices": note(d), "length_ticks": d.int(1, 960)}),
            "midi.range_delete" => json!({"clip": d.of(&midi)?, "start_ticks": 240, "end_ticks": d.int(241, 3840), "shift": d.yes()}),
            "midi.range_insert" => json!({"clip": d.of(&midi)?, "at_ticks": d.int(0, 3840), "length_ticks": d.int(1, 960)}),
            "midi.notes_fix_overlaps" => json!({"clip": d.of(&midi)?}),
            "midi.step_set" => json!({"clip": d.of(&midi)?, "pitch": d.int(30, 90), "step": d.below(32), "on": d.yes()}),
            "midi.step_fill" => json!({"clip": d.of(&midi)?, "pitch": d.int(30, 90), "every": d.int(1, 8)}),
            "midi.step_randomize" => json!({"clip": d.of(&midi)?, "pitches": [d.int(30, 90)], "density": d.int(0, 100), "seed": d.below(1000)}),
            "midi.notes_paste" => json!({"clip": d.of(&midi)?, "at_ticks": d.int(0, 3840)}),
            _ => return None,
        },
    ))
}

/// The song itself: Undo leaves the selection, the view and live input alone on purpose.
fn song(s: &Session) -> Value {
    let mut v = serde_json::to_value(s).unwrap();
    v.as_object_mut().unwrap().remove("edit");
    // Save picks the oldest version that can say all there is in the song.
    v.as_object_mut().unwrap().remove("format_version");
    // Save lets go of the stored performances of deleted clips.
    let clips: Vec<String> = s.tracks.iter().flat_map(|t| &t.playlists).flat_map(|p| &p.clips).map(|c| c.id.0.to_string()).collect();
    v["midi_originals"].as_object_mut().unwrap().retain(|id, _| clips.contains(id));
    for t in v["tracks"].as_array_mut().unwrap() {
        for live in ["record_arm", "input_monitor"] {
            t["mixer"].as_object_mut().unwrap().remove(live);
        }
    }
    v
}

/// Where two documents first differ.
fn difference(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: std::collections::BTreeSet<_> = x.keys().chain(y.keys()).collect();
            keys.into_iter().find_map(|k| difference(x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null), &format!("{path}.{k}")))
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            x.iter().zip(y).enumerate().find_map(|(i, (x, y))| difference(x, y, &format!("{path}[{i}]")))
        }
        _ if a == b => None,
        _ => {
            let short = |v: &Value| v.to_string().chars().take(160).collect::<String>();
            Some(format!("{path}: {} -> {}", short(a), short(b)))
        }
    }
}

fn unsound(s: &Session) -> Option<String> {
    for t in &s.tracks {
        for p in &t.playlists {
            for c in &p.clips {
                if c.length <= 0 || c.fade_in.len > c.length || c.fade_out.len > c.length {
                    return Some(format!("clip {} on {}: length {}, fades {} and {}", c.id, t.name, c.length, c.fade_in.len, c.fade_out.len));
                }
            }
            if !p.clips.is_sorted_by_key(|c| c.start) {
                return Some(format!("the clips on {} are out of order", t.name));
            }
        }
    }
    None
}

/// Commands that work on clips without ever taking sound away: what a track plays, it still plays after.
const KEEPS_ALL: &[&str] = &[
    "edit.fades_create",
    "edit.fades_delete",
    "edit.fade_to_start",
    "edit.fade_to_end",
    "edit.separate",
    "edit.separate_on_grid",
    "edit.separate_at_transients",
    "edit.heal",
    "clip.gain_render",
    "clip.group",
    "clip.ungroup",
];

/// The stretches where there are clips.
fn stretches(clips: &[soundcraft_model::Clip]) -> Vec<Range> {
    let mut clips: Vec<Range> = clips.iter().map(|c| c.range()).collect();
    clips.sort_by_key(|r| r.start);
    let mut all: Vec<Range> = Vec::new();
    for r in clips {
        match all.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => all.push(r),
        }
    }
    all
}

/// The stretches where each track has clips, by track.
fn covered(s: &Session) -> Vec<(u64, Vec<Range>)> {
    s.tracks.iter().map(|t| (t.id.0, stretches(t.clips()))).collect()
}

/// A stretch that had clips and has none now.
fn hole(before: &Session, now: &Session) -> Option<String> {
    let now = covered(now);
    covered(before).into_iter().find_map(|(id, all)| {
        let left = &now.iter().find(|(i, _)| *i == id)?.1;
        let gone = all.iter().find(|r| !left.iter().any(|l| l.start <= r.start && l.end >= r.end))?;
        Some(format!("track {id} had clips over {gone:?}, now {left:?}").chars().take(300).collect())
    })
}

/// What the first `most` samples sound like.
fn render(s: &Session, most: i64) -> Vec<Vec<f32>> {
    let end = s.tracks.iter().flat_map(|t| t.clips()).map(|c| c.start + c.length).max().unwrap_or(0).clamp(48_000, most);
    soundcraft_mix::render_range(s, Range::new(0, end), 512)
}

fn heard(a: &[Vec<f32>], b: &[Vec<f32>]) -> Option<String> {
    if a.len() != b.len() || a.first().map(Vec::len) != b.first().map(Vec::len) {
        return Some(format!("{} x {:?} against {} x {:?}", a.len(), a.first().map(Vec::len), b.len(), b.first().map(Vec::len)));
    }
    let different = |(x, y): &(&f32, &f32)| x.to_bits() != y.to_bits() && !(**x == 0.0 && **y == 0.0);
    let (count, first, most) = a.iter().zip(b).fold((0, usize::MAX, 0f32), |(n, first, most), (a, b)| {
        let pairs = || a.iter().zip(b);
        (
            n + pairs().filter(different).count(),
            first.min(pairs().position(|p| different(&p)).unwrap_or(usize::MAX)),
            pairs().fold(most, |m, (x, y)| m.max((x - y).abs())),
        )
    });
    (count > 0).then(|| format!("{count} samples differ, the first at {first}, by up to {most}"))
}

/// What went wrong, and how: a shorter list of commands counts only if it goes wrong the same way.
struct Fault {
    kind: String,
    detail: String,
    ran: Vec<String>,
}

/// Undo and Redo of the step just taken, when it made one: `undo` is how many there were before it.
fn back_and_forth(e: &mut Engine, before: &Session, undo: usize) -> Option<(&'static str, String)> {
    if e.undo_history().len() <= undo {
        return None;
    }
    let after = e.session_arc();
    e.undo();
    if let Some(at) = difference(&song(before), &song(e.session()), "") {
        return Some(("Undo", at));
    }
    e.redo();
    difference(&song(&after), &song(e.session()), "").map(|at| ("Redo", at))
}

/// [`play_steps`], where a panic is a fault as well: outside a command nothing catches it, and the seed would be lost.
fn play(steps: &[Step], saved: Option<&str>, sound: Option<i64>) -> Result<Vec<String>, Fault> {
    let ran = std::cell::RefCell::default();
    let played = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play_steps(steps, saved, sound, &ran)));
    played.unwrap_or_else(|why| {
        let text = why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(ToString::to_string));
        Err(Fault { kind: "a panic, with sound".into(), detail: text.unwrap_or_default(), ran: ran.take() })
    })
}

fn play_steps(steps: &[Step], saved: Option<&str>, sound: Option<i64>, log: &std::cell::RefCell<Vec<String>>) -> Result<Vec<String>, Fault> {
    let mut e = soundcraft_engine::demo::demo_engine();
    if let Some(path) = saved {
        // The demo's recordings, played from the files of a saved song.
        e = Engine::default();
        assert!(io::open_session(&mut e, path).unwrap().is_empty());
    }
    e.set_history_limit(100_000);
    let mut ran = Vec::new();
    let mut kept = takes::Kept::default();
    let first = e.session_arc();
    let fault = |kind: String, detail: String, ran: &[String]| Fault { kind, detail, ran: ran.to_vec() };
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name).join("Song.scraft").to_string_lossy().into_owned();
    for step in steps {
        // Now and then a take or an import. Some are undone and stay so: what comes next may use their numbers.
        if (2..6).contains(&(step.0 % 40)) {
            let d = &mut Dice(step.0);
            let (before, undo) = (e.session_arc(), e.undo_history().len());
            // Named before it runs, in case it panics.
            log.borrow_mut().push(format!("a take or import from {}", step.0));
            let done = match takes::step(&mut e, d, dir.path()) {
                Ok(Some(done)) => done,
                Ok(None) => continue,
                Err((kind, detail)) => return Err(fault(kind, detail, &ran)),
            };
            ran.push(done.what);
            if let Some(why) = unsound(e.session()) {
                return Err(fault("a take or import leaves a damaged song".into(), why, &ran));
            }
            if let Some((kind, at)) = back_and_forth(&mut e, &before, undo) {
                return Err(fault(format!("{kind} of a take or import"), at, &ran));
            }
            if d.below(4) == 0 && e.undo_history().len() > undo {
                e.undo();
                ran.push("undo".into());
            } else {
                kept.add(done.kept);
            }
            log.borrow_mut().clone_from(&ran);
            continue;
        }
        // Now and then a save on the way, sometimes into another folder: Undo then goes back across it.
        let (id, params) = match step.0 % 40 {
            0 | 1 => ("session.save_as", json!({"path": file(if step.0 % 40 == 0 { "Song" } else { "Copy" })})),
            _ => match command(*step, e.session()) {
                Some(command) => command,
                None => continue,
            },
        };
        let (before, undo) = (e.session_arc(), e.undo_history().len());
        let result = e.execute(id, &params);
        let params = if id == "session.save_as" { json!(step.0 % 40) } else { params };
        ran.push(format!("{id} {params}{}", if result.is_err() { "  (refused)" } else { "" }));
        log.borrow_mut().clone_from(&ran);
        match result {
            Err(EngineError::Internal(_, why)) => return Err(fault(format!("{id} panics"), why, &ran)),
            Err(why) => {
                if !Arc::ptr_eq(&before, &e.session_arc())
                    && let Some(at) = difference(&song(&before), &song(e.session()), "")
                {
                    return Err(fault(format!("{id} refuses, but changes the song"), format!("{why}; {at}"), &ran));
                }
                continue;
            }
            Ok(_) => {}
        }
        if let Some(why) = unsound(e.session()) {
            return Err(fault(format!("{id} leaves a damaged song"), why, &ran));
        }
        if KEEPS_ALL.contains(&id)
            && let Some(why) = hole(&before, e.session())
        {
            return Err(fault(format!("{id} loses part of a clip"), why, &ran));
        }
        if let Some((kind, at)) = back_and_forth(&mut e, &before, undo) {
            return Err(fault(format!("{kind} of {id}"), at, &ran));
        }
    }
    let last = e.session_arc();
    let sounds = sound.map(|most| render(&last, most));
    let path = file("Song");
    io::save_session(&mut e, &path).map_err(|why| fault("Save fails".into(), why.to_string(), &ran))?;
    let mut again = Engine::default();
    let missing = io::open_session(&mut again, &path).map_err(|why| fault("the saved song can't be opened".into(), why.to_string(), &ran))?;
    if !missing.is_empty() {
        return Err(fault("the saved song misses files".into(), missing.join("; "), &ran));
    }
    if let Some(at) = difference(&song(e.session()), &song(again.session()), "") {
        return Err(fault("the reopened song differs".into(), at, &ran));
    }
    let edit = |s: &Session| serde_json::to_value(&s.edit).unwrap();
    if let Some(at) = difference(&edit(e.session()), &edit(again.session()), "edit") {
        return Err(fault("the reopened song has other settings".into(), at, &ran));
    }
    if let (Some(sounds), Some(most)) = (&sounds, sound) {
        if let Some(how) = heard(sounds, &render(&last, most)) {
            return Err(fault("the same song sounds different the second time".into(), how, &ran));
        }
        if let Some(how) = heard(sounds, &render(e.session(), most)) {
            return Err(fault("the song sounds different after Save".into(), how, &ran));
        }
        if let Some(how) = heard(sounds, &render(again.session(), most)) {
            return Err(fault("the reopened song sounds different".into(), how, &ran));
        }
    }
    for (s, when) in [(e.session(), "Save"), (again.session(), "Save and reopening")] {
        if let Some(how) = kept.changed(s) {
            return Err(fault(format!("a take or import holds other audio after {when}"), how, &ran));
        }
    }
    let saved = song(e.session());
    let steps = e.undo_history().len();
    while e.undo() {}
    if let Some(at) = difference(&names_only(&song(&first)), &names_only(&song(e.session())), "") {
        return Err(fault("Undo to the start".into(), at, &ran));
    }
    // Not a take that was undone last.
    while e.undo_history().len() < steps && e.redo() {}
    if let Some(at) = difference(&names_only(&saved), &names_only(&song(e.session())), "") {
        return Err(fault("Redo to the end".into(), at, &ran));
    }
    if let Some(how) = kept.changed(e.session()) {
        return Err(fault("a take or import holds other audio after Undo and Redo to the end".into(), how, &ran));
    }
    if let (Some(sounds), Some(most)) = (&sounds, sound)
        && let Some(how) = heard(sounds, &render(e.session(), most))
    {
        return Err(fault("the song sounds different after Undo and Redo to the end".into(), how, &ran));
    }
    Ok(ran)
}

/// Save writes where the recordings are now, and the song's name, into every version, so those don't count here.
fn names_only(v: &Value) -> Value {
    let mut v = v.clone();
    v.as_object_mut().unwrap().remove("name");
    for s in v["sources"].as_array_mut().unwrap() {
        for place in ["path", "unsaved"] {
            s.as_object_mut().unwrap().remove(place);
        }
    }
    v
}

/// Leaves out commands for as long as the same thing still goes wrong. A slow computer stops at two minutes, with the
/// shortest list it has by then.
fn shorten(mut steps: Vec<Step>, mut fault: Fault, saved: Option<&str>, sound: Option<i64>) -> Fault {
    let began = std::time::Instant::now();
    let mut size = steps.len().div_ceil(2);
    loop {
        let mut at = 0;
        let mut shorter = false;
        while at < steps.len() {
            if began.elapsed().as_secs() >= 120 {
                return fault;
            }
            let mut less = steps.clone();
            less.drain(at..(at + size).min(steps.len()));
            match play(&less, saved, sound) {
                Err(same) if same.kind == fault.kind => (steps, fault, shorter) = (less, same, true),
                _ => at += size,
            }
        }
        if size == 1 && !shorter {
            return fault;
        }
        if !shorter || size > 1 {
            size = size.div_ceil(2).max(1);
        }
    }
}

#[test]
fn random_sessions_survive_save_undo_and_redo() {
    let var = |name: &str| std::env::var(name).ok();
    let seeds =
        var("SOUNDCRAFT_RANDOM_SEEDS").and_then(|v| v.split_once("..").and_then(|(a, b)| Some(a.parse().ok()?..b.parse().ok()?))).unwrap_or(0..4);
    // The first seconds are enough for the short run.
    let most = if var("SOUNDCRAFT_RANDOM_SEEDS").is_some() { 1_440_000 } else { 96_000 };
    let steps = var("SOUNDCRAFT_RANDOM_STEPS").and_then(|v| v.parse().ok()).unwrap_or(60);
    let dir = tempfile::tempdir().unwrap();
    let demo = dir.path().join("Demo").join("Demo.scraft").to_string_lossy().into_owned();
    io::save_session(&mut soundcraft_engine::demo::demo_engine(), &demo).unwrap();
    let mut faults = 0;
    for seed in seeds {
        let mut dice = Dice(seed);
        let steps: Vec<Step> = (0..steps).map(|_| Step(dice.next())).collect();
        let saved = (seed % 2 == 1).then_some(demo.as_str());
        match play(&steps, saved, Some(most)) {
            Ok(ran) => {
                let of = |what: &str| ran.iter().filter(|r| r.starts_with(what)).count();
                println!(
                    "seed {seed}: {} audio takes, {} MIDI takes and {} imports among {} commands",
                    of("record audio"),
                    of("record MIDI"),
                    of("import "),
                    ran.len()
                );
            }
            Err(fault) => {
                let sound = fault.kind.contains("sound").then_some(most);
                let fault = shorten(steps, fault, saved, sound);
                println!("seed {seed}: FAULT {}\n    {}\n    {}", fault.kind, fault.detail, fault.ran.join("\n    "));
                faults += 1;
            }
        }
    }
    assert_eq!(faults, 0, "see the lists above");
}
