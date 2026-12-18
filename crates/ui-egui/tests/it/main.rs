//! Integration tests, built as one test binary: each file is a module.
//!
//! Tests that switch the process-wide Light/Dark palette, and `recovery.rs` (whose autosave locks
//! leak into child processes other tests start), are separate binaries in `tests/`.

/// The hosts' scan lists are shared by every test in this binary: a test that changes them (installing a fixture,
/// scanning), or that counts on a window staying idle or keeping what it announced while it is drawn, holds this so
/// another test's scan publishing meanwhile doesn't count as a change under it.
pub(crate) static HOSTS_SCAN: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn hosts_scan_lock() -> std::sync::MutexGuard<'static, ()> {
    HOSTS_SCAN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod appearance;
mod audio_device;
mod auto_rename;
mod beat_analysis;
mod bounce;
mod bounce_dialog;
mod clear_solos_key;
mod clip_gain_fader;
mod clip_gain_line;
mod clip_looping;
mod clip_menu;
mod color_palette;
mod command_reachability;
mod commands_filter;
mod docking_columns;
mod docking_workflows;
mod edit_menu;
mod edit_modes;
mod edit_window_headers;
mod focused_dialog_buttons;
mod group_dialog;
mod groups_list_actions;
mod header_meters;
mod hide_floating;
mod idle;
mod import_browse;
mod insert_bypass_gestures;
mod insert_drag;
mod insert_on_many_tracks;
mod key_families;
mod long_menu_scroll;
mod marker_dialog;
mod media_catalog;
mod menu_search;
mod midi_double_click;
mod midi_editor_keys;
mod midi_front_visibility;
mod midi_header_menus;
mod midi_inputs;
mod midi_panel;
mod midi_quantize;
mod midi_tools;
mod midi_view_switch;
mod mix_all_views_insert_instrument;
mod mix_color_bands;
mod mix_comments;
mod mix_folders;
mod mix_narrow_headers;
mod mix_preamp;
mod mix_scrolling;
mod mix_separate;
mod name_plates;
mod new_midi_clip;
mod new_tracks;
mod open_on_insert;
mod palette;
mod plugin_browser;
mod plugin_default_reset;
mod plugin_eq_view;
mod plugin_fine_sliders;
mod plugin_manager;
mod plugin_slot;
mod plugin_typed_values;
mod plugin_window;
mod plugin_window_reuse;
mod pro_tools_keys;
mod record_hint;
mod rename_dialog;
mod rtp_window;
mod sampler_window;
mod save_as_replace;
mod save_changes;
mod scroll_into_view;
mod send_fine_adjustment;
mod send_window;
mod session_view_focus;
mod setup_forms;
mod shared_controls;
mod shortcuts;
mod side_lists_access;
mod side_lists_text;
mod solo_mute_clicks;
mod strip_silence_dialog;
mod strip_silence_rectangles;
mod strip_silence_rename;
mod strip_silence_sliders;
mod sub_counter;
mod toolbar_fit;
mod toolbar_scroll;
mod toolbar_tempo;
mod track_height;
mod track_list;
mod track_name_menu;
mod track_preset_state;
mod trackpad;
mod tracks_list_folders;
mod tracks_scroll_bar;
mod undo_history;
mod unloop_dialog;
mod value_forms;
mod waveform;
mod window_configurations;
mod window_shortcuts;
mod zoom_centre;
mod zoom_toggle;
