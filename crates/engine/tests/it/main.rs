//! Integration tests, built as one test binary: each file is a module.

::core::cfg_select! { craft_wingman => { ::craft_ai_agents::wingman::host!(); } _ => {
mod armed_input_monitoring;
mod bounce;
mod clap_e2e;
mod commit_multichannel;
mod consolidate_selection;
mod current_feet_frames_position;
mod edit_modes;
mod fader_merge_full_history;
mod float_source_preservation;
mod folder_moves;
mod heal_safety;
mod hostile_params;
mod hostile_sessions;
mod long_renders;
mod media_catalog;
mod midi_offset;
mod min_secs_with_timecode_counter;
mod mix_required_params;
mod new_track_rows;
mod processing_keeps_crossfades;
mod random_edits;
mod recording;
mod selection_repeat;
mod session_inspect;
mod session_transport;
mod split_into_mono;
mod step_grid;
mod sysex_import;
mod time_key_signatures;
mod track_name_collisions;
mod track_palette_color;
mod trim_to_selection;
}} // wingman:host
