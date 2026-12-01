# Wingman command index — SoundCraft

[Guide](wingman.md) · [Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

Most timeline operations use session samples. MIDI region positions use musical ticks; phrase notes are relative to the clip. Look up the native signature before editing. The catalog below names the model-facing functions; the active section and access mode determine which ones are offered on a turn.

## Direct tools

| Tool | Use |
| --- | --- |
| `muz_reference` | Read the built-in composition language guide and a complete two-track .muz example. |
| `muz_check` | Compile source without editing; inspect voices, note counts, spans and diagnostics. |
| `muz_read` | Retrieve a source-backed clip's authored text, voice, revision and whether the current notes match. |
| `muz_apply` | Create playable tracks or revise one identified score clip as one Undo step. |
| `session_info` | Read session format, sample rate and current edit range. |
| `list_tracks` | List tracks and mixer state, in pages of 40. |
| `list_clips` | List clips in the track's active playlist, in pages of 40. Positions are samples. |
| `list_markers` | Read memory locations, in pages of 40. Positions are samples. |
| `split_track` | Separate clips crossing an exact sample position on one track, without splitting its neighbors. |
| `add_marker` | Add a named memory location at an absolute sample offset. |
| `set_track_pan` | Set one panner: -1 left, 0 center, 1 right. Channel index 0 is mono or left, 1 is stereo right. |
| `trim_clip` | Move one clip edge to an absolute sample offset in the current edit mode. Shuffle can move subsequent clips. |
| `list_volume_envelope` | Read a track's volume automation breakpoints in pages of 40; times are samples, values are dB. |
| `set_volume_breakpoint` | Insert or replace the native volume automation breakpoint at this exact sample. |
| `rename_track` | Rename one session track by ID. |
| `set_track_volume` | Set the track fader in dB; active native mix groups follow normally. |
| `rename_clip` | Rename one playlist clip without renaming its source file. |
| `set_clip_gain` | Set one playlist clip's gain in dB without changing the mixer fader. |
| `find_sound_command` | Search native timeline, track, MIDI, mixer, effect, routing, conductor, playlist and automation tools. Includes exact parameter contract; use an ID as query for its details. |
| `edit_sound_command` | Apply one discovered native edit. Supply named targets and the documented typed fields; undo follows the project. |
| `read_sound_studio` | Page through sources, buses, groups, tempo or meter; for a track read mixer, playlists, automation or points (lane index). No source audio is sent. |
| `list_sound_plugins` | List built-in effects and instruments, or give an exact ID for parameter names, ranges and defaults. Use offset for additional entries. |
| `create_midi_region` | Place an empty MIDI region in free space on a MIDI/instrument track. Start and length are musical ticks from session start. Returns clip ID and ticks per quarter. |
| `write_midi_phrase` | Write up to 512 notes/chords into one MIDI clip as one undoable edit. Times are clip-local ticks, pitch 0–127, velocity 1–127, channel 0–15. Inspect afterwards for sorted indices. |
| `read_piano_roll` | Read notes by index with clip-local timing and ticks per quarter. |

## Native command IDs

Use the discovery tool above for the argument names, units and availability of a specific ID. These IDs are arguments to a tool, not independently advertised functions.

| Access | Group | IDs |
| --- | --- | --- |
| Edit | audiosuite | `audiosuite.process` |
| Edit | track | `track.input`, `track.bypass_inserts`, `track.change_width`, `track.coalesce_trim`, `track.color`, `track.comments`, `track.convert_aux_to_folder`, `track.create_click`, `track.delete`, `track.designate_target_playlist`, `track.duplicate`, `track.elastic`, `track.group`, `track.group_modify`, `track.group_toggle`, `track.make_inactive`, `track.move`, `track.move_to_folder`, `track.move_to_new_folder`, `track.mute_sends`, `track.new`, `track.object`, `track.output`, `track.playlist_duplicate`, `track.playlist_new`, `track.playlist_promote`, `track.playlist_select`, `track.remove_from_folder`, `track.rename`, `track.show_target_playlist`, `track.timebase`, `track.trim_automation_write`, `track.ungroup`, `track.vca` |
| Edit | automation | `automation.clear`, `automation.clip_gain_to_volume`, `automation.copy_to_send`, `automation.set_point`, `automation.thin`, `automation.volume_to_clip_gain`, `automation.write_range` |
| Edit | clip | `clip.auto_rename`, `clip.bring_to_front`, `clip.color`, `clip.edit_lock`, `clip.effects_bypass`, `clip.effects_set`, `clip.elastic_properties`, `clip.gain`, `clip.group`, `clip.identify_sync_point`, `clip.loop`, `clip.place_source`, `clip.quantize_to_grid`, `clip.rating`, `clip.remove_sync_point`, `clip.rename`, `clip.send_to_back`, `clip.time_lock`, `clip.ungroup`, `clip.unloop` |
| Edit | edit | `edit.duplicate`, `edit.fades_create`, `edit.fades_delete`, `edit.move_clips`, `edit.mute_clips`, `edit.separate`, `edit.separate_on_grid`, `edit.trim_clip` |
| Edit | event | `event.add_key_change`, `event.change_duration`, `event.change_velocity`, `event.extract_chords`, `event.flatten_performance`, `event.identify_beat`, `event.meter`, `event.quantize`, `event.remove_duplicate_notes`, `event.restore_performance`, `event.tempo`, `event.tempo_constant`, `event.tempo_linear`, `event.tempo_parabolic`, `event.tempo_remove`, `event.tempo_s_curve`, `event.transpose` |
| Edit | markers | `markers.add`, `markers.delete`, `markers.edit` |
| Edit | midi | `midi.note_delete`, `midi.note_edit`, `midi.notes_move` |
| Edit | mix | `mix.automation_mode`, `mix.insert`, `mix.insert_bypass`, `mix.insert_move`, `mix.insert_param`, `mix.insert_params`, `mix.insert_remove`, `mix.instrument`, `mix.instrument_param`, `mix.mute`, `mix.new_bus`, `mix.pan`, `mix.phase_invert`, `mix.send`, `mix.send_level`, `mix.send_remove`, `mix.send_surround_pan`, `mix.solo`, `mix.solo_safe`, `mix.surround_pan`, `mix.trim`, `mix.volume` |
