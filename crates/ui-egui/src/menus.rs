//! The menu bar, built from the incumbent's menu catalog so every item has its place. Items
//! that map to a command are live; the rest are shown disabled (and listed in the parity report).
//! A few features we do not have yet keep their catalog place as placeholders
//! ([`catalog::PLACEHOLDERS`]): they are never interactive and say so on hover, as the Preferences
//! placeholders do.

use crate::{MainWindow, SoundApp};
use serde_json::{Value, json};
use soundcraft_engine::catalog;
use soundcraft_engine::cmd::INSERT_SECTIONS;
use soundcraft_model::{Session, TrackId};

pub mod dynamic;

pub(crate) const CLIP_GAIN_DIALOG_COMMAND: &str = "ui.clip_gain_dialog";
const CLIP_GAIN_DIALOG_PATH: &str = "Clip > Clip Gain > Adjust Clip Gain...";
pub(crate) const CLIP_GAIN_DIALOG_LABEL: &str = "Adjust Clip Gain...";

/// Check rows that the macOS menu bar appends to its Window menu: (command, label). Each one flips
/// its command when clicked. That menu bar is built from the menu tree, which has no such rows; the
/// in-window menu bar draws its own by hand, below the tree's entries. "Video in Separate Window"
/// is one of those and is not here yet: it also needs the in-window row's check for whether the
/// picture can leave the window.
pub const WINDOW_TOGGLES: &[(&str, &str)] = &[("window.mix_separate", "Mix in Separate Window")];

/// UI-layer commands: (id, label, catalog path or "", shortcut).
pub const UI_COMMANDS: &[(&str, &str, &str, Option<&str>)] = &[
    ("app.checkForUpdates", "Check for Updates…", "", None),
    ("ui.dock", "Arrange Panel", "", None),
    ("ui.midi_learn", "MIDI Learn", "", None),
    ("ui.dock.reset", "Reset Panel Layout", "Window > Reset Panel Layout", None),
    ("window.mix", "Mix", "Window > Mix", Some("Cmd+=")),
    ("window.edit", "Edit", "Window > Edit", Some("Cmd+=")),
    ("window.toggle_mix_edit", "Toggle Mix/Edit", "", Some("Cmd+=")),
    ("window.mix_separate", "Mix in Separate Window", "", None),
    ("window.plugins_separate", "Plugins in Separate Windows", "", None),
    ("window.transport", "Transport", "Window > Transport", Some("Cmd+1")),
    ("window.big_counter", "Big Counter", "Window > Big Counter", Some("Cmd+3")),
    ("window.memory_locations", "Memory Locations", "Window > Memory Locations", Some("Cmd+5")),
    ("window.undo_history", "Undo History", "Window > Undo History", None),
    ("window.plugins", "Plugin Manager", "Window > Plugin Manager", None),
    ("window.plugin_browser", "Plugin Browser", "Window > Plugin Browser", None),
    ("ui.plugin_slot", "Insert Plugin", "", None),
    ("ui.plugin_thumbnail", "Capture Thumbnail", "", None),
    ("window.clip_list", "Clip List", "Window > Clip List", None),
    ("window.track_list", "Track List", "View > Other Displays > Track List", None),
    ("window.clip_list_view", "Clip List", "View > Other Displays > Clip List", None),
    ("window.narrow_mix", "Narrow Mix", "View > Narrow Mix", Some("Cmd+Alt+M")),
    ("file.import_audio.cancel", "Cancel Import", "", None),
    ("session.open.cancel", "Cancel Opening Session", "", None),
    ("window.session_info", "Session Info", "", None),
    ("window.audio_health", "Session Audio Health", "", None),
    ("window.about", "About SoundCraft", "", None),
    ("window.close", "Close Window", "Window > Close Window", Some("Cmd+W")),
    ("window.hide_floating", "Hide All Floating Windows", "Window > Hide All Floating Windows", Some("Cmd+Ctrl+W")),
    ("window.plugin", "Show Plugin Window", "", None),
    ("window.plugin_close", "Close Plugin Window", "", None),
    ("window.plugin_keep", "Keep Plugin Window", "", None),
    ("window.plugin_compare", "Compare Plugin Settings", "", None),
    ("window.plugin_copy_settings", "Copy Plugin Settings", "", None),
    ("window.plugin_paste_settings", "Paste Plugin Settings", "", None),
    ("window.plugin_presets", "Show Plugin Preset List", "", None),
    ("window.plugin_preset", "Load Plugin Preset", "", None),
    ("window.plugin_ask_again", "Ask Plugin for Its Settings Again", "", None),
    ("window.midi_editor", "MIDI Editor", "Window > MIDI Editor", None),
    // The MIDI Editor's view. With the pointer over the piano roll, the keys of the Edit window's zoom commands run
    // these instead (`shortcuts::roll_zoom`), so they have none of their own.
    ("ui.midi_view", "Set MIDI Editor View", "", None),
    ("ui.midi_zoom", "Zoom MIDI Editor", "", None),
    ("ui.midi_fit", "Fit Clip in MIDI Editor", "", None),
    ("ui.midi_zoom_in", "MIDI Editor Zoom In", "", None),
    ("ui.midi_zoom_out", "MIDI Editor Zoom Out", "", None),
    ("ui.midi_zoom_in_vertical", "MIDI Editor Taller Rows", "", None),
    ("ui.midi_zoom_out_vertical", "MIDI Editor Shorter Rows", "", None),
    ("window.universe", "Universe", "View > Other Displays > Universe", Some("Alt+7")),
    ("window.video", "Video", "Window > Video", Some("Cmd+9")),
    ("window.video_separate", "Video in Separate Window", "", None),
    ("window.video_fullscreen", "Video Full Screen", "", None),
    ("window.video_universe", "Video Universe", "Window > Video Universe", None),
    ("window.automation", "Automation", "Window > Automation", Some("Cmd+4")),
    ("window.color_palette", "Color Palette", "Window > Color Palette", None),
    ("window.color_palette_hold", "Hold Palette Color", "", None),
    ("window.disk_usage", "Disk Usage", "Window > Disk Usage", None),
    ("window.system_usage", "System Usage", "Window > System Usage", None),
    ("window.tuner", "Tuner", "Window > Tuner", None),
    ("window.task_manager", "Task Manager", "Window > Task Manager", Some("Alt+'")),
    ("window.metadata", "Metadata Inspector", "Window > Metadata Inspector", None),
    ("window.event_list", "MIDI Event List", "Window > MIDI Event List", Some("Alt+=")),
    ("window.midi_keyboard", "MIDI Keyboard", "Window > MIDI Keyboard", Some("Shift+K")),
    ("window.step_grid", "Step Sequencer", "", None),
    ("window.workspace", "Workspace", "Window > New Workspace > Default", Some("Alt+I")),
    ("window.workspace_presets", "Workspace", "Window > New Workspace > Track Presets", None),
    ("window.workspace_sounds", "Workspace", "Window > New Workspace > Soundbase", None),
    ("window.workspace_front", "Workspaces to Front", "Window > Workspaces > Bring to Front", Some("Alt+J")),
    ("window.workspace_close", "Close All Workspaces", "Window > Workspaces > Close All Workspaces", None),
    ("window.configurations", "Window Configuration List", "Window > Configurations > Window Configuration List", Some("Cmd+Alt+J")),
    ("window.config_new", "New Configuration", "Window > Configurations > New Configuration...", None),
    ("window.config_update", "Update Active Configuration", "Window > Configurations > Update Active Configuration", None),
    ("window.config_auto_update", "Auto-Update Active Configuration", "Window > Configurations > Auto-Update Active Configuration", None),
    ("window.renderer", "Renderer", "Window > Renderer", None),
    ("window.loudness", "Loudness", "", None),
    ("meters.loudness", "Read Loudness", "", None),
    ("meters.loudness_reset", "Reset Loudness", "", None),
    ("window.ui_customization", "UI Customization", "Window > UI Customization", None),
    ("window.arrange_tile", "Tile", "Window > Arrange > Tile", None),
    ("window.arrange_tile_h", "Tile Horizontal", "Window > Arrange > Tile Horizontal", None),
    ("window.arrange_tile_v", "Tile Vertical", "Window > Arrange > Tile Vertical", None),
    ("window.arrange_cascade", "Cascade", "Window > Arrange > Cascade", None),
    ("window.midi_front", "MIDI Editors to Front", "Window > MIDI Editors > Bring to Front", None),
    ("window.midi_back", "MIDI Editors to Back", "Window > MIDI Editors > Send to Back", None),
    ("window.clip_effects", "Clip Effects", "Window > Clip Effects", None),
    ("window.clip_effects_dock", "Clip Effects", "View > Other Displays > Lower Dock > Clip Effects", Some("Alt+6")),
    ("window.search", "Search", "Window > Pro Tools Search", Some("Cmd+Ctrl+S")),
    ("window.score", "Score Editor", "Window > Score Editor", Some("Cmd+Ctrl+=")),
    ("window.beat_detective", "Beat Analysis", "", None),
    ("window.tempo_ops", "Tempo Operations", "", None),
    ("window.time_ops", "Time Operations", "", None),
    ("window.midi_ops", "MIDI Operations", "", None),
    ("window.input_quantize", "Input Quantize", "", None),
    ("window.rtp", "MIDI Real-Time Properties", "", None),
    ("window.midi_track_offsets", "MIDI Track Offsets", "", None),
    ("window.import_aaf", "Import Session Data (AAF)", "", None),
    ("window.playback_engine", "Playback Engine", "", None),
    ("ui.audio_device", "Audio Device", "", None),
    ("ui.audio_load", "Audio Load", "", None),
    ("midi.keyboard_send", "MIDI Keyboard Note", "", None),
    ("ui.tuner", "Tuner Input, Reference and Reading", "", None),
    ("window.io_setup", "I/O Setup", "", None),
    ("window.shortcuts", "Keyboard Shortcuts", "", None),
    ("ui.shortcut", "Set Keyboard Shortcut", "", None),
    ("ui.shortcut_set", "Use Keyboard Shortcut Set", "", None),
    ("view.mix_section", "Mix Window View", "", None),
    ("view.scroll_into_view", "Scroll Into View", "", None),
    ("view.clip_list_files", "Show Files in Clip List", "", None),
    ("view.clip_list_clips", "Show Clips in Clip List", "", None),
    ("view.mix_find", "Find Mix Strips", "", None),
    ("view.mix_spill", "Spill in Mix", "", None),
    (CLIP_GAIN_DIALOG_COMMAND, CLIP_GAIN_DIALOG_LABEL, CLIP_GAIN_DIALOG_PATH, None),
    ("ui.new_tracks_dialog", "New Tracks…", "", None),
    ("ui.bounce_dialog", "Bounce Mix…", "", None),
    ("ui.set", "Set UI State", "", None),
    ("ui.language", "Language", "", None),
    ("ui.theme", "Appearance", "", None),
    ("ui.interface_scale", "Interface Scale", "", None),
    ("ui.theme.colors", "Custom Colors", "", None),
    ("ui.theme.color", "Set Custom Color", "", None),
    ("ui.theme.reset", "Reset Custom Colors", "", None),
    ("ui.theme.export", "Export Look", "", None),
    ("ui.theme.import", "Import Look", "", None),
    ("ui.theme.look", "Choose Look", "", None),
    ("ui.plugin_skin", "Plugin Skin", "", None),
    ("ui.reverb_advanced", "Advanced View of Convolution Reverb", "", None),
    ("ui.plugin_display", "Plugin Meter or Graph", "", None),
    ("ui.reduce_visual_effects", "Reduce Visual Effects", "", None),
    ("ui.midi_output_compensation", "Delay Compensation for External MIDI Notes", "", None),
    ("ui.insert_slots", "Insert Slots Layout", "", None),
    ("ui.undo_levels", "Levels of Undo", "", None),
    ("ui.sends_default", "Sends Default to", "", None),
    ("ui.f11_wait_for_note", "Use F11 for Wait for Note", "", None),
    ("ui.link_record_play_faders", "Link Record and Play Faders", "", None),
    ("ui.src_quality", "Sample Rate Conversion Quality", "", None),
    ("ui.loop_record_new_playlists", "Create New Playlists when Loop Recording", "", None),
    ("ui.agent_settings", "Agent Settings", "", None),
];

/// Extra catalog mappings handled by the UI layer.
pub fn ui_aliases() -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&str, &str)> = UI_COMMANDS.iter().filter(|c| !c.2.is_empty()).map(|c| (c.2, c.0)).collect();
    v.extend(mix_view_aliases().iter().copied());
    v.extend(AUDIOSUITE.iter().map(|(p, _)| (*p, "audiosuite.process")));
    v.extend(MENU_WINDOWS.iter().copied());
    v.extend(RULER_ITEMS.iter().copied());
    v
}

/// The items for the rulers whose own name is a submenu of the reference menu.
const RULER_ITEMS: &[(&str, &str)] =
    &[("View > Rulers > Tempo > Tempo Ruler", "view.ruler"), ("View > Rulers > Key Signature > Key Signature Ruler", "view.ruler")];

/// The Mix Window Views leaves the Mix window implements. Object, Analog Saturation and Delay
/// Compensation are left out: their menu items stay disabled until the behaviour exists.
/// The insert sections come from [`INSERT_SECTIONS`]; [`mix_view_labels`] lists both.
const MIX_VIEW_LABELS: &[&str] =
    &["Sends A-E", "Sends F-J", "I/O", "Track Color", "Comments", "EQ Curve", "Meters and Faders", "All", "Minimal", "Mic Preamps", "Instruments"];

fn mix_view_labels() -> impl Iterator<Item = &'static str> {
    INSERT_SECTIONS.iter().map(|s| s.label).chain(MIX_VIEW_LABELS.iter().copied())
}

/// Mix-view menu paths, allocated once. Rebuilding them on every menu draw leaked a copy per frame.
fn mix_view_aliases() -> &'static [(&'static str, &'static str)] {
    static ALIASES: std::sync::OnceLock<Vec<(&str, &str)>> = std::sync::OnceLock::new();
    ALIASES.get_or_init(|| {
        mix_view_labels()
            .map(|sec| {
                let path: &'static str = Box::leak(format!("View > Mix Window Views > {sec}").into_boxed_str());
                (path, "view.mix_section")
            })
            .collect()
    })
}

/// AudioSuite catalog entries → our processes (functional equivalents, our own plugins).
pub const AUDIOSUITE: &[(&str, &str)] = &[
    ("AudioSuite > EQ > Channel Strip", "channel_strip"),
    ("AudioSuite > EQ > EQ3 1-Band", "eq_1band"),
    ("AudioSuite > EQ > EQ3 7-Band", "eq_7band"),
    ("AudioSuite > Dynamics > BF-76", "compressor"),
    ("AudioSuite > Dynamics > Channel Strip", "channel_strip"),
    ("AudioSuite > Dynamics > Dyn3 Compressor/Limiter", "compressor"),
    ("AudioSuite > Dynamics > Dyn3 De-Esser", "de_esser"),
    ("AudioSuite > Dynamics > Dyn3 Expander/Gate", "expander_gate"),
    ("AudioSuite > Dynamics > Maxim", "maximizer"),
    ("AudioSuite > Pitch Shift > Pitch II", "pitch_shift"),
    ("AudioSuite > Pitch Shift > Pitch Shift Legacy", "pitch_shift"),
    ("AudioSuite > Pitch Shift > Time Shift", "time_stretch"),
    ("AudioSuite > Pitch Shift > Vari-Fi", "speed_ramp"),
    ("AudioSuite > Reverb > D-Verb", "room_reverb"),
    ("AudioSuite > Delay > Mod Delay III", "mod_delay"),
    ("AudioSuite > Modulation > Sci-Fi", "ring_mod"),
    ("AudioSuite > Harmonic > Eleven Lite", "saturator"),
    ("AudioSuite > Harmonic > Lo-Fi", "lofi"),
    ("AudioSuite > Harmonic > Recti-Fi", "rectifier"),
    ("AudioSuite > Harmonic > SansAmp PSA-1", "saturator"),
    ("AudioSuite > Other > DC Offset Removal", "dc_offset_removal"),
    ("AudioSuite > Other > Duplicate", "duplicate"),
    ("AudioSuite > Other > Gain", "gain"),
    ("AudioSuite > Other > Invert", "invert"),
    ("AudioSuite > Other > Normalize", "normalize"),
    ("AudioSuite > Other > Reverse", "reverse"),
    ("AudioSuite > Other > Signal Generator", "signal_generator"),
    ("AudioSuite > Other > Time Compression Expansion", "time_stretch"),
];

/// Commands that open a dialog when invoked from a menu (programmatic calls never do).
const DIALOG_COMMANDS: &[&str] = &[
    "clip.clear",
    "clip.unloop",
    "track.delete",
    "track.commit",
    "track.bounce",
    "track.scroll_to",
    "track.playlist_delete_unused",
    "markers.add",
    "track.new",
    "track.duplicate",
    "track.batch_rename",
    "clip.batch_rename",
    "file.bounce_mix",
    "session.new",
    "file.import_audio",
    "file.import_midi",
    "session.open",
    "session.save",
    "session.save_as",
    "session.save_copy",
    "track.group",
    "edit.repeat",
    "edit.shift",
    "edit.fades_create",
    "setup.session",
    "setup.midi_input_filter",
    "event.add_key_change",
    "setup.current_timecode",
    "setup.current_feet_frames",
    "setup.video_sync_offset",
    "event.quantize",
    "event.transpose",
    "edit.strip_silence",
    "clip.auto_rename",
    "clip.rename",
    "clip.loop",
    "clip.elastic_properties",
];

/// Shared menu hierarchy for egui and native desktop hosts.
pub struct MenuNode {
    pub label: String,
    pub path: String,
    pub children: Vec<MenuNode>,
}

fn insert_path(roots: &mut Vec<MenuNode>, line: &str) {
    let parts: Vec<&str> = line.split(" > ").collect();
    let mut level = roots;
    let mut path = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            path.push_str(" > ");
        }
        path.push_str(p);
        let idx = match level.iter().position(|n| n.path == path) {
            Some(i) => i,
            None => {
                level.push(MenuNode { label: display_menu_label(&path, p), path: path.clone(), children: Vec::new() });
                level.len() - 1
            }
        };
        let Some(node) = level.get_mut(idx) else { break };
        level = &mut node.children;
    }
}

/// Offline leaves whose name waits on RFC-0029. They keep the catalog's own text and are listed
/// beside the processor that implements them, so no menu item disappears.
const DEFERRED_LABELS: &[&str] = &["AudioSuite > Pitch Shift > Pitch Shift Legacy", "AudioSuite > Other > Time Compression Expansion"];

/// Display names come from our processor registry; paths remain legacy automation keys.
fn display_menu_label(path: &str, fallback: &str) -> String {
    if path == "Setup > Preferences..." {
        return SETTINGS_MENU_LABEL.into();
    }
    if DEFERRED_LABELS.contains(&path) {
        return fallback.to_string();
    }
    if let Some((_, process)) = AUDIOSUITE.iter().find(|(key, _)| *key == path) {
        if let Some(info) = soundcraft_dsp::plugin_info(process) {
            return info.name.to_string();
        }
        let label = match *process {
            "pitch_shift" => "Pitch Shift",
            "time_stretch" => "Time Stretch",
            "speed_ramp" => "Speed Ramp",
            _ => fallback,
        };
        return label.to_string();
    }
    soundcraft_engine::feature_names::display_label(fallback).to_string()
}

pub fn tree() -> Vec<MenuNode> {
    let mut roots: Vec<MenuNode> = Vec::new();
    let mut processors = std::collections::HashSet::new();
    for line in catalog::catalog() {
        // Several legacy entries map to one processor. List it once per category,
        // while keeping every historical path accepted by command_for_path. A deferred leaf keeps
        // its own catalog name, so it is not folded into the processor it shares.
        if !DEFERRED_LABELS.contains(&line)
            && let Some((_, process)) = AUDIOSUITE.iter().find(|(path, _)| *path == line)
        {
            let category = line.rsplit_once(" > ").map_or(line, |(category, _)| category);
            if !processors.insert((category, *process)) {
                continue;
            }
        }
        insert_path(&mut roots, line);
    }
    insert_path(&mut roots, "Window > Reset Panel Layout");
    insert_path(&mut roots, "Track > Batch Rename Tracks");
    insert_path(&mut roots, "Clip > Batch Rename Clips");
    // Our own windows: one looks after the plugins installed, the other picks plugins to use in the session.
    insert_path(&mut roots, "Window > Plugin Manager");
    insert_path(&mut roots, "Window > Plugin Browser");
    insert_path(&mut roots, "Window > Tuner");
    // Not in the observed catalog either; Pro Tools lists it right under Identify Sync Point.
    if let Some(clip) = roots.iter_mut().find(|n| n.path == "Clip") {
        let at = clip.children.iter().position(|n| n.path == "Clip > Identify Sync Point").map_or(clip.children.len(), |i| i + 1);
        clip.children.insert(at, MenuNode { label: "Remove Sync Point".into(), path: "Clip > Remove Sync Point".into(), children: Vec::new() });
    }
    if let Some(edit) = roots.iter_mut().find(|n| n.path == "Edit") {
        let path = "Edit > Invert Clip Mute";
        let at = edit.children.iter().position(|n| n.path == "Edit > Mute").map_or(edit.children.len(), |i| i + 1);
        edit.children.insert(at, MenuNode { label: display_menu_label(path, "Invert Clip Mute"), path: path.into(), children: Vec::new() });

        // Not in the observed catalog (#1623): right above Shift, which moves clips in time.
        let at = edit.children.iter().position(|n| n.path == "Edit > Shift...").unwrap_or(edit.children.len());
        for (i, label) in ["Move to Track Above", "Move to Track Below"].into_iter().enumerate() {
            edit.children.insert(at + i, MenuNode { label: label.into(), path: format!("Edit > {label}"), children: Vec::new() });
        }

        // Not in the incumbent catalog: room tone fills gaps left by edits (and by Strip Silence) with
        // recorded silence, so it sits right under Strip Silence.
        let at = edit.children.iter().position(|n| n.path == "Edit > Strip Silence").map_or(edit.children.len(), |i| i + 1);
        let leaf = |label: &str| MenuNode { label: label.into(), path: format!("Edit > Room Tone > {label}"), children: Vec::new() };
        let children = vec![leaf("Set Room Tone"), leaf("Fill Gaps with Room Tone"), leaf("Clear Room Tone")];
        edit.children.insert(at, MenuNode { label: "Room Tone".into(), path: "Edit > Room Tone".into(), children });
    }
    // Not in the incumbent catalog: they act like Transpose, on the notes selected in the MIDI
    // Editor or on the selected clips, so they follow it.
    if let Some(ops) =
        roots.iter_mut().find(|n| n.path == "Event").and_then(|event| event.children.iter_mut().find(|n| n.path == "Event > MIDI Operations"))
    {
        let at = ops.children.iter().position(|n| n.path == "Event > MIDI Operations > Transpose...").map_or(ops.children.len(), |i| i + 1);
        let leaf = |label: &str| MenuNode { label: label.into(), path: format!("Event > MIDI Operations > {label}"), children: Vec::new() };
        ops.children.splice(at..at, [leaf("Reverse Notes"), leaf("Invert Pitches"), leaf("Double Length"), leaf("Halve Length")]);
    }
    // Not in the incumbent catalog, but the only UI path to an empty MIDI clip (#282).
    // It creates a clip rather than acting on the selected ones, so it leads the Clip menu.
    insert_path(&mut roots, "Clip > New MIDI Clip");
    insert_path(&mut roots, CLIP_GAIN_DIALOG_PATH);
    if let Some(clip) = roots.iter_mut().find(|n| n.path == "Clip") {
        clip.children.rotate_right(1);
    }
    // Not in the incumbent catalog: whether arming a track also monitors its input (#42), right
    // under Low Latency Monitoring.
    if let Some(options) = roots.iter_mut().find(|n| n.path == "Options") {
        let label = "Monitor Input on Record-Enabled Tracks";
        let at = options.children.iter().position(|n| n.path == "Options > Low Latency Monitoring").map_or(options.children.len(), |i| i + 1);
        options.children.insert(at, MenuNode { label: label.into(), path: format!("Options > {label}"), children: Vec::new() });
    }
    // Not in the observed catalog (#864): the way back from Split into Mono, right under it.
    if let Some(track) = roots.iter_mut().find(|n| n.path == "Track") {
        let label = "Merge into Stereo";
        let at = track.children.iter().position(|n| n.path == "Track > Split into Mono").map_or(track.children.len(), |i| i + 1);
        track.children.insert(at, MenuNode { label: label.into(), path: format!("Track > {label}"), children: Vec::new() });
    }
    // Not in the observed catalog: these two rulers share their name with a submenu, so the ruler's
    // own item leads it.
    if let Some(rulers) = roots.iter_mut().find(|n| n.path == "View").and_then(|n| n.children.iter_mut().find(|n| n.path == "View > Rulers")) {
        for (path, _) in RULER_ITEMS {
            let Some((menu, label)) = path.rsplit_once(" > ") else { continue };
            if let Some(menu) = rulers.children.iter_mut().find(|n| n.path == menu) {
                menu.children.insert(0, MenuNode { label: label.into(), path: path.to_string(), children: Vec::new() });
            }
        }
    }
    // Not in the incumbent catalog: the open format other programs save a song in, right under the AAF and OMF import.
    if let Some(import) = roots.iter_mut().find(|n| n.path == "File").and_then(|n| n.children.iter_mut().find(|n| n.path == "File > Import")) {
        let label = "Session Data (DAWproject)...";
        let at = import.children.iter().position(|n| n.path == "File > Import > Session Data...").map_or(import.children.len(), |i| i + 1);
        import.children.insert(at, MenuNode { label: label.into(), path: format!("File > Import > {label}"), children: Vec::new() });
    }
    // Not in the incumbent catalog either: hopping from marker to marker (#2893).
    insert_path(&mut roots, "Event > Go to Next Marker");
    insert_path(&mut roots, "Event > Go to Previous Marker");
    add_insert_sections(&mut roots);
    for (path, _) in MENU_WINDOWS {
        insert_path(&mut roots, path);
    }
    roots
}

/// The observed catalog ends at Inserts F-J: the sections for the slots after it follow that item, in each menu that
/// lists the sections.
fn add_insert_sections(roots: &mut [MenuNode]) {
    for (menu, submenu) in [("View", "View > Mix Window Views"), ("View", "View > Edit Window Views"), ("Track", "Track > Bypass Inserts")] {
        let Some(node) = roots.iter_mut().find(|n| n.path == menu).and_then(|n| n.children.iter_mut().find(|n| n.path == submenu)) else { continue };
        let mut at = node.children.len();
        for section in INSERT_SECTIONS {
            let path = format!("{submenu} > {}", section.label);
            match node.children.iter().position(|n| n.path == path) {
                Some(i) => at = i + 1,
                None => {
                    node.children.insert(at, MenuNode { label: section.label.into(), path, children: Vec::new() });
                    at += 1;
                }
            }
        }
    }
}

pub const SETTINGS_MENU_LABEL: &str = "Settings...";

/// On macOS Settings belongs to the application menu, outside the catalog tree.
pub fn menu_tree(mac: bool) -> Vec<MenuNode> {
    let mut roots = tree();
    if mac && let Some(setup) = roots.iter_mut().find(|node| node.path == "Setup") {
        setup.children.retain(|node| node.path != "Setup > Preferences...");
    }
    roots
}

/// Whether plugin windows can be native windows here (`window.plugins_separate`).
pub(crate) fn plugins_can_separate(app: &SoundApp) -> bool {
    !app.docking_context.as_ref().map_or(crate::video_window::EMBEDDED_UNTIL_ASKED, egui::Context::embed_viewports)
}

/// The in-window menu bar, drawn through the shared craft-menu bar (`crate::menubar`).
pub fn menu_bar(app: &mut SoundApp, ui: &mut egui::Ui) {
    crate::menubar::show(app, ui);
}

/// The first selected instrument track, in track order, or else the first selected MIDI track, which can have an
/// instrument of its own too.
pub(crate) fn instrument_track(s: &soundcraft_model::Session) -> Option<soundcraft_model::TrackId> {
    use soundcraft_model::TrackKind;
    let first = |kind| s.tracks.iter().find(|t| t.kind == kind && s.edit.selected_tracks.contains(&t.id)).map(|t| t.id);
    first(TrackKind::Instrument).or_else(|| first(TrackKind::Midi))
}

/// Engine commands that only store state for a feature that isn't implemented yet, or that need a
/// window the GUI doesn't have, with what is missing. The GUI offers none of them (no control or Search row; a menu leaf keeps its place,
/// disabled) and `ui.menu.invoke` refuses them, so nothing claims an effect it doesn't have
/// (AGENTS.md rule 15); engine callers still reach them and are told so in the result. Remove one
/// when its feature lands.
pub const NOT_IMPLEMENTED: &[(&str, &str)] = &[
    ("track.object", "object routing isn't implemented"),
    // Run from the window, with the id or the menu path, it has no parameters and only reads the
    // record folders, so nothing would happen (#3039). Engine callers still set them with `{path}`.
    ("setup.disk_allocation", "there is no window to choose the record folders"),
    ("view.edit_mic_preamps", UNUSED),
    ("view.edit_object", UNUSED),
    ("view.edit_realtime_properties", UNUSED),
    ("view.edit_track_color", UNUSED),
    ("view.edit_marker_controls", UNUSED),
    ("view.edit_pinned_tracks", UNUSED),
    ("view.ruler_key_staff", UNUSED),
    ("view.midi_input_display", UNUSED),
    ("view.midi_editor_clip_effects", UNUSED),
    ("view.clip_processing_state", UNUSED),
    ("view.clip_channel_name", UNUSED),
    ("view.clip_scene_take", UNUSED),
    ("view.clip_overwrite_indicator", UNUSED),
    ("view.clip_copy_move_indicators", UNUSED),
    ("view.clip_ara_note_overlay", UNUSED),
    ("view.clip_all_channels", UNUSED),
    ("view.automation_trim_playlist", UNUSED),
    ("view.automation_composite_playlist", UNUSED),
    ("view.expanded_sends_all", UNUSED),
    ("view.expanded_sends_none", UNUSED),
    ("view.expanded_send_a", UNUSED),
    ("view.expanded_send_b", UNUSED),
    ("view.expanded_send_c", UNUSED),
    ("view.expanded_send_d", UNUSED),
    ("view.expanded_send_e", UNUSED),
    ("view.expanded_send_f", UNUSED),
    ("view.expanded_send_g", UNUSED),
    ("view.expanded_send_h", UNUSED),
    ("view.expanded_send_i", UNUSED),
    ("view.expanded_send_j", UNUSED),
    ("view.track_transcription_lane", UNUSED),
    ("view.dropped_video_frame_indicator", UNUSED),
    ("view.transport_synchronization", UNUSED),
    ("options.dynamic_transport", UNUSED),
    ("options.marker_target_follows_selection", UNUSED),
    ("options.auto_spot_clips", UNUSED),
    ("options.calibration_mode", UNUSED),
    ("options.midi_live_mode", UNUSED),
];

/// What is missing for a switch whose setting no code reads (an `unused` one in the engine's
/// `view_more.rs` and `setup_more.rs`).
const UNUSED: &str = "nothing uses this setting yet";

/// Menu leaves without a command of their own, kept, disabled, for a feature that isn't implemented
/// yet, with what is missing: they say so on hover, as the catalog's placeholders do, and
/// `ui.menu.invoke` refuses them. Search leaves them out too. (The Solo Mode leaf for Momentary is
/// refused the same way, by `unavailable_solo_mode`.)
const NOT_AVAILABLE_YET: &[(&str, &str)] = &[
    ("View > Mix Window Views > Object", "object routing isn't implemented"),
    ("Options > Markers Follow Edit", "edits don't move markers yet"),
    ("View > Marker Displays > Folder Lines", "folder tracks don't show marker lines yet"),
    ("View > Marker Displays > Ruler Lane Color", "marker rulers have no lane color yet"),
];

/// Whether the menu leaf at `path` is kept for a feature that isn't implemented yet.
pub(crate) fn is_not_available_yet(path: &str) -> bool {
    NOT_AVAILABLE_YET.iter().any(|(p, _)| *p == path)
}

/// Whether the menu leaf `path`, which runs command `id`, is disabled for good and says "Not
/// available yet." on hover.
pub(crate) fn says_not_available_yet(path: &str, id: Option<&str>) -> bool {
    catalog::is_placeholder(path) || unavailable_parts(id.unwrap_or_default(), path).is_some()
}

/// Why the window doesn't run command `id` reached through menu leaf `path`, if either belongs to a
/// feature that isn't implemented yet.
pub fn unavailable(id: &str, path: &str) -> Option<String> {
    unavailable_parts(id, path).map(|(item, why)| format!("`{item}` isn't available yet: {why}"))
}

/// The command or menu leaf [`unavailable`] refuses, and what is missing, in English.
fn unavailable_parts<'a>(id: &'a str, path: &'a str) -> Option<(&'a str, &'static str)> {
    let command = NOT_IMPLEMENTED.iter().find(|(c, _)| *c == id).map(|(_, why)| (id, *why));
    command
        .or_else(|| {
            // `ui.menu.invoke` may name only the command. Mix Window Views share one, which works for the others.
            let named = |leaf: &str| path.is_empty() && id != "view.mix_section" && catalog::implemented_by(leaf, &[]).as_deref() == Some(id);
            NOT_AVAILABLE_YET.iter().find(|(leaf, _)| *leaf == path || named(leaf)).map(|(leaf, why)| (*leaf, *why))
        })
        .or_else(|| unavailable_solo_mode(path).then_some((path, SOLO_MODE_UNAVAILABLE)))
}

/// What is missing for engine command `id`, which [`NOT_IMPLEMENTED`] lists.
pub(crate) fn not_implemented(id: &str) -> Option<&'static str> {
    NOT_IMPLEMENTED.iter().find(|(c, _)| *c == id).map(|(_, why)| *why)
}

/// The `window.*` command that opens the window of engine command `id`, when only its menu item opens one: the engine
/// command, run by itself, returns the window's state (or, for Beat Analysis, runs without its window). Found by the
/// menu item's path, the command's menu and label; Beat Analysis is "Event > Beat Detective" in the menu. The item is
/// one of [`MENU_WINDOWS`] or a window command's own (Undo History).
pub(crate) fn window_command_of(id: &str) -> Option<&'static str> {
    let command = soundcraft_engine::find_command(id)?;
    let path =
        if id == "event.beat_detective" { "Event > Beat Detective".to_owned() } else { format!("{} > {}", command.menu.join(" > "), command.label) };
    let own = UI_COMMANDS.iter().map(|c| (c.2, c.0));
    MENU_WINDOWS.iter().copied().chain(own).find(|(p, w)| *p == path && w.starts_with("window.")).map(|(_, w)| w)
}

/// Resolve the command behind a menu leaf, including UI dialog overrides.
pub fn command_for_path(path: &str, extra: &[(&str, &str)]) -> Option<String> {
    catalog::implemented_by(path, extra).or_else(|| MENU_WINDOWS.iter().find(|(p, _)| *p == path).map(|(_, w)| w.to_string()))
}

/// Enabled and checked state shared by all menu presentations.
pub fn item_state(app: &SoundApp, path: &str, id: Option<&str>) -> (bool, bool) {
    // Not checked either, even when an older session has the switch on: it does nothing.
    if is_not_available_yet(path) {
        return (false, false);
    }
    let recovery_modal = !app.leftovers.is_empty() && app.docking_context.as_ref().is_some_and(|ctx| crate::os_dialog::take_modal(ctx).is_some());
    let enabled = if app.ui.show_preferences || recovery_modal || says_not_available_yet(path, id) {
        false
    } else {
        match id {
            Some("setup.preferences") => preferences_menu_enabled(app),
            Some("edit.undo") if app.undo_takes_back_pick() => true,
            Some(CLIP_GAIN_DIALOG_COMMAND) => crate::dialogs::selected_audio_clip(&app.engine).is_some(),
            // Chosen with nothing selected it says "Select an audio clip." (see `menu_only`), as with some other clips selected.
            Some(i @ "clip.elastic_properties") => !app.engine.blocked_while_recording(i),
            Some(i)
                if i.starts_with("window.")
                    || i.starts_with("view.mix_section")
                    || matches!(i, "audiosuite.process" | "ui.dock" | "ui.dock.reset") =>
            {
                true
            }
            Some(i) => soundcraft_engine::find_command(i).is_some_and(|c| (c.enabled)(&app.engine).is_ok() && !app.engine.blocked_while_recording(i)),
            None => false,
        }
    };
    (enabled, checked_state(app, path, id))
}

/// Preferences cannot replace audio resources while transport is active, and opens over no other modal dialog (nor
/// another Preferences, nor Recover Unsaved Work, which `app.leftovers` holds): the menu bar's ⌘, reaches it past the
/// dialog's window.
pub(crate) fn preferences_menu_enabled(app: &SoundApp) -> bool {
    !app.ui.show_preferences
        && app.dialogs.open.is_none()
        && app.framework_dialogs.is_empty()
        && app.leftovers.is_empty()
        && !app.opening.pending()
        && !app.is_playing()
        && !app.engine.transport.recording
}

fn preferences_command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let open = p.get("value").and_then(Value::as_bool).unwrap_or(!app.ui.show_preferences);
    if open && !app.ui.show_preferences && !preferences_menu_enabled(app) {
        return Err("Preferences are not available now".into());
    }
    app.ui.show_preferences = open;
    if !open {
        crate::preferences::discard_drafts(app);
    }
    Ok(json!({"value": open}))
}

fn checked_state(app: &SoundApp, path: &str, id: Option<&str>) -> bool {
    let e = &app.engine.session().edit;
    match id {
        Some("window.plugins") => app.ui.show_plugins,
        Some("window.plugin_browser") => app.ui.show_plugin_browser,
        Some("clip.gain_bypass") => soundcraft_engine::cmd::selected_gain_is_bypassed(&app.engine),
        Some("options.loop_playback") => e.loop_playback,
        Some("options.loop_record") => e.loop_record,
        Some("options.quickpunch") => e.quickpunch,
        Some("options.pre_post_roll") => e.pre_post_roll,
        Some("options.link_timeline_edit") => e.link_timeline_edit,
        Some("options.link_track_edit") => e.link_track_edit,
        Some("options.insertion_follows_playback") => e.insertion_follows_playback,
        Some("options.tab_to_transient") => e.tab_to_transient,
        Some("options.automation_follows_edit") => e.automation_follows_edit,
        Some("options.markers_follow_edit") => e.markers_follow_edit,
        Some("options.click") => e.click,
        Some("options.delay_compensation") => e.delay_compensation,
        Some("options.low_latency_monitoring") => e.flag("options.low_latency_monitoring"),
        Some("options.pre_fader_metering") => e.pre_fader_metering,
        Some("options.midi_thru") => soundcraft_mix::midi_thru_enabled(app.engine.session()),
        Some("options.monitor_record_enabled_input") => soundcraft_mix::monitors_armed_input(app.engine.session()),
        Some("options.solo_mode_afl") => soundcraft_mix::listen_mode(app.engine.session()) == Some(soundcraft_mix::ListenMode::Afl),
        Some("options.solo_mode_pfl") => soundcraft_mix::listen_mode(app.engine.session()) == Some(soundcraft_mix::ListenMode::Pfl),
        Some("options.solo_mode") => match path.rsplit(" > ").next().unwrap_or("") {
            // The mode in effect: a stored AFL or PFL without a path plays as SIP.
            l if l.starts_with("SIP") => soundcraft_mix::listen_mode(app.engine.session()).is_none(),
            l if l.starts_with("X-OR") => e.solo_mode.contains("xor"),
            "Latch" => !e.solo_mode.contains("xor"),
            _ => false,
        },
        Some("view.ruler") => path.rsplit(" > ").next().map(ruler_id).is_some_and(|r| e.rulers.iter().any(|x| x == r)),
        Some("view.main_counter") => path.rsplit(" > ").next().map(ruler_id).is_some_and(|r| e.main_counter.id() == r),
        Some("window.mix") => app.ui.window == MainWindow::Mix,
        Some("window.edit") => app.ui.window == MainWindow::Edit,
        Some("window.mix_separate") => app.ui.mix_separate,
        Some("window.track_list") => app.ui.show_tracks_list,
        Some("window.clip_list_view") | Some("window.clip_list") => app.ui.show_clip_list,
        Some("window.narrow_mix") => app.ui.narrow_mix,
        Some("window.renderer") => app.extra.show_renderer,
        Some("window.ui_customization") => app.extra.show_ui_customization,
        Some("window.config_auto_update") => app.extra.auto_update_config,
        Some("view.mix_section") => path.rsplit(" > ").next().map(mix_section_id).is_some_and(|s| app.ui.mix_views.iter().any(|v| v == s)),
        // Edit Window Views: `view.edit_io` shows the column of the flag `edit_view.io`. All and Minimal have no flag.
        Some(id) => id.strip_prefix("view.edit_").is_some_and(|view| e.flag(&format!("edit_view.{view}"))),
        None => false,
    }
}

fn ruler_id(label: &str) -> &'static str {
    match label {
        "Bars|Beats" => "bars_beats",
        "Min:Secs" => "min_secs",
        "Timecode" => "timecode",
        "Feet+Frames" => "feet_frames",
        "Samples" => "samples",
        "Tempo" | "Tempo Ruler" => "tempo",
        "Meter" => "meter",
        "Markers" => "markers",
        "Key Signature" | "Key Signature Ruler" => "key",
        "Chord Symbols" => "chords",
        _ => "",
    }
}

fn mix_section_id(label: &str) -> &'static str {
    if let Some(section) = INSERT_SECTIONS.iter().find(|s| s.label == label) {
        return section.id;
    }
    match label {
        "Sends A-E" => "sends_ae",
        "Sends F-J" => "sends_fj",
        "I/O" => "io",
        "Track Color" => "color",
        "Comments" => "comments",
        "EQ Curve" => "eq_curve",
        "Meters and Faders" => "meters",
        "All" => "all",
        "Minimal" => "minimal",
        "Mic Preamps" => "mic_preamps",
        "Instruments" => "instruments",
        _ => "",
    }
}

/// What is missing for the Solo Mode leaves [`unavailable_solo_mode`] names.
const SOLO_MODE_UNAVAILABLE: &str = "solos are heard in place (sip)";

/// Solo Mode leaves for modes the mixer doesn't have (`options.solo_mode` refuses them): never
/// enabled, and `ui.menu.invoke` refuses them too.
fn unavailable_solo_mode(path: &str) -> bool {
    path.strip_prefix("Options > Solo Mode > ").is_some_and(|leaf| leaf.starts_with("Momentary"))
}

/// Whether picking Solo Mode command `id` with `params` asks for AFL or PFL while the session has no
/// AFL/PFL path: the window then offers to open I/O Setup instead of switching.
pub(crate) fn wants_afl_pfl_path(app: &SoundApp, id: &str, params: &Value) -> bool {
    let listen = match id {
        "options.solo_mode_afl" | "options.solo_mode_pfl" => true,
        "options.solo_mode" => matches!(params.get("mode").and_then(Value::as_str), Some("afl" | "pfl")),
        _ => false,
    };
    listen && soundcraft_mix::afl_pfl_path_index(app.engine.session()).is_none()
}

/// Parameters implied by the menu item a command was reached through.
pub(crate) fn params_for(path: &str, id: &str) -> Value {
    let leaf = path.rsplit(" > ").next().unwrap_or("");
    match id {
        "view.ruler" => json!({"ruler": ruler_id(leaf)}),
        "view.main_counter" => json!({"format": ruler_id(leaf)}),
        "options.scrolling" => {
            json!({"mode": match leaf { "No Scrolling" => "none", "After Playback" => "after_playback", "Continuous" => "continuous", "Center Playhead" => "center", _ => "page" }})
        }
        // Each Solo Mode leaf sets only its own choice: the mode, or Latch / X-OR.
        "options.solo_mode" => match leaf {
            l if l.starts_with("X-OR") => json!({"xor": true}),
            "Latch" => json!({"xor": false}),
            l if l.starts_with("AFL") => json!({"mode": "afl"}),
            l if l.starts_with("PFL") => json!({"mode": "pfl"}),
            "Momentary" => json!({"mode": "momentary"}),
            _ => json!({"mode": "sip"}),
        },
        "clip.rating" => json!({"rating": leaf.parse::<u8>().unwrap_or(0)}),
        "track.change_width" => json!({"format": leaf}),
        "view.mix_section" => json!({"section": mix_section_id(leaf)}),
        "audiosuite.process" => json!({"process": AUDIOSUITE.iter().find(|(p, _)| *p == path).map_or("", |(_, x)| *x)}),
        _ => json!({}),
    }
}

/// `ui.agent_settings`: the agent settings of Preferences › AI Agents (`{connectAgents?,
/// allowAgentControl?, controlPort?, readRoot?, writeRoot?, whenAppClosed?: launch|headless|error}`);
/// without params, the settings and where the agents link stands.
#[cfg(not(target_arch = "wasm32"))]
fn agent_settings(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    // Agent folders in force: an agent's request, or input it queued (clicks through Preferences).
    // The agent settings choose those folders, so only the person changes them.
    if p.as_object().is_some_and(|p| !p.is_empty()) && soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err("the agent settings choose the folders agents may use; only the person can change them, in Settings › AI Agents".into());
    }
    // Who lets agents in is the person's own choice: never a control request (any program that can
    // read the `--control` token could send it) nor the input one queued (a click on the page).
    let consent = ["connectAgents", "allowAgentControl"].iter().any(|key| p.get(key).is_some());
    if consent && (app.remote_request || crate::control::gesture_pending(app)) {
        return Err(
            "'Let AI agents use this window' and 'Allow Agent Control' let agents in; only the person can change them, in Settings › AI Agents"
                .into(),
        );
    }
    match app.agents_mut() {
        Some(agents) => agents.command(p),
        None => Err("this window doesn't take agents: only a Stable SoundCraft window with preferences does".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn agent_settings(_: &mut SoundApp, _: &Value) -> Result<Value, String> {
    Err("agents work in the desktop app, not in the browser".into())
}

/// Menu items that open a SoundCraft window when clicked (programmatic calls still run the command).
pub(crate) const MENU_WINDOWS: &[(&str, &str)] = &[
    ("Setup > Appearance", "window.ui_customization"),
    ("File > Import > Session Data...", "file.import_aaf"),
    ("File > Export > Selected Tracks as New AAF/OMF...", "file.export_aaf"),
    ("Setup > Hardware...", "window.playback_engine"),
    ("Setup > Playback Engine...", "window.playback_engine"),
    ("Setup > MIDI > MIDI Input Devices...", "window.playback_engine"),
    ("Setup > I/O...", "window.io_setup"),
    ("Setup > Keyboard Shortcuts...", "window.shortcuts"),
    ("Setup > Session", "setup.session"),
    ("Event > Beat Detective", "window.beat_detective"),
    ("Event > Tempo Operations > Tempo Operations Window", "window.tempo_ops"),
    ("Event > Time Operations > Time Operations Window", "window.time_ops"),
    ("Event > MIDI Operations > MIDI Operations Window", "window.midi_ops"),
    ("Event > MIDI Operations > Input Quantize...", "window.input_quantize"),
    ("Event > MIDI Real-Time Properties", "window.rtp"),
    ("Event > MIDI Track Offsets", "window.midi_track_offsets"),
    ("Event > Step Sequencer", "window.step_grid"),
];

/// The shortcut an engine or window command has now: the one the person set, else its default.
pub fn shortcut_for(id: &str) -> Option<String> {
    crate::keymap::shortcut_of(id)
}

pub(crate) fn track_activation_label(session: &Session, targets: impl IntoIterator<Item = TrackId>) -> &'static str {
    let mut states = targets.into_iter().filter_map(|id| session.track(id)).map(|track| track.inactive);
    if states.next() == Some(true) && states.all(|inactive| inactive) {
        crate::localization::text("Make Active")
    } else {
        crate::localization::text("Make Inactive")
    }
}

/// Labels for commands whose action depends on the current state.
pub fn live_label(app: &SoundApp, id: Option<&str>) -> Option<String> {
    let e = &app.engine;
    match id? {
        "edit.undo" if app.undo_takes_back_pick() => Some(crate::localization::text("Stop Waiting for the Plugin").into()),
        "edit.undo" => Some(e.undo_label().map_or_else(
            || crate::localization::text("Can't Undo").into(),
            |l| crate::localized_format!("Undo {l}", l = crate::localization::text(l)),
        )),
        "edit.redo" => Some(e.redo_label().map_or_else(
            || crate::localization::text("Can't Redo").into(),
            |l| crate::localized_format!("Redo {l}", l = crate::localization::text(l)),
        )),
        "track.make_inactive" => Some(track_activation_label(e.session(), e.target_tracks()).into()),
        _ => None,
    }
}

pub(crate) fn invoke_clip_gain_dialog(app: &mut SoundApp) -> Result<(), &'static str> {
    let Some(clip) = crate::dialogs::selected_audio_clip(&app.engine) else {
        let message = app.ui.language.text("Select an audio clip.");
        app.ui.say(message.to_owned());
        return Err(message);
    };
    app.dialogs.open_clip_gain(app.engine.session(), clip);
    Ok(())
}

/// A menu command that must wait for the take being recorded is refused here: it is run so the engine refuses it
/// with its reason, which goes on the status line and is returned. None when the command may go on. The dialog-only
/// ids stand for the command their dialog runs (`ui.new_tracks_dialog` for `track.new`).
pub fn refuse_while_recording(app: &mut SoundApp, id: &str) -> Option<String> {
    let runs = match id {
        "ui.new_tracks_dialog" => "track.new",
        "ui.bounce_dialog" => "file.bounce_mix",
        _ => id,
    };
    if !app.engine.blocked_while_recording(runs) {
        return None;
    }
    Some(app.run(runs, json!({})).err().unwrap_or_default())
}

/// Menu-style invocation: may open a dialog. A command that waits for the take being recorded is refused
/// ([`refuse_while_recording`]); a caller that reports to someone checks that first.
pub fn invoke_menu(app: &mut SoundApp, id: &str, path: &str) {
    // The macOS menu bar comes here outside an update: the window never stands still for a plugin's try.
    let _no_wait = soundcraft_mix::TryWaiting::set(false);
    // The native application menu is still accessible during publication. Treat its
    // Quit like a window close, deferring the ordinary save decision until success.
    if id == "app.quit" && crate::bounce::defer_close(app) {
        return;
    }
    if crate::bounce::publication_command(app, id).is_some() || crate::work::refuses(app, id) {
        return;
    }
    if let Some((item, why)) = unavailable_parts(id, path) {
        app.ui.say(crate::localized_format!("`{item}` isn't available yet: {why}", item = item, why = crate::localization::text(why)));
        return;
    }
    // A command that waits for the take is greyed out in its menu, but Search and `ui.menu.invoke` reach it all
    // the same: it is refused before any dialog or the save question, which would stop the take.
    if refuse_while_recording(app, id).is_some() {
        return;
    }
    if id == "file.import_aaf" || path == "File > Import > Session Data..." {
        let _ = crate::aaf_import::command(app, &json!({}));
        return;
    }
    if id == "setup.preferences" {
        let _ = app.run(id, json!({"value": true}));
        return;
    }
    if id == "transport.record" {
        let _ = app.record_from_window();
        return;
    }
    // Setup › MIDI › MIDI Studio opens the system's MIDI setup, as Pro Tools does (p.196).
    if id == "setup.midi_studio" {
        let _ = app.run(id, json!({"open": true}));
        return;
    }
    // Search lists this setting: picking it opens Preferences where it is set, when the
    // Preferences menu itself is enabled (not while playing or recording).
    if id == "ui.src_quality" {
        if !preferences_menu_enabled(app) {
            return;
        }
        app.ui.preferences_page = crate::preferences::PreferencesPage::Processing;
        let _ = app.run("setup.preferences", json!({"value": true}));
        return;
    }
    // Learning needs a target: the menu and palette have none, so say where to start it.
    if id == "ui.midi_learn" {
        app.ui.status =
            crate::localization::text("MIDI Learn: right-click a Volume, Pan, Mute, Solo or send control in Mix (Shift+F10 on the focused control).")
                .to_owned();
        return;
    }
    // A caller with no menu path (Search, for the UI rows) opens a window by its own id, and an open one stays open. A
    // real menu item keeps its own behaviour: Window › UI Customization, a path of no `MENU_WINDOWS` entry, toggles.
    if let Some((_, w)) =
        MENU_WINDOWS.iter().find(|(p, _)| *p == path).or_else(|| path.is_empty().then(|| MENU_WINDOWS.iter().find(|(_, w)| *w == id)).flatten())
        && w.starts_with("window.")
    {
        let _ = app.run(w, json!({"value": true}));
        let section = match path {
            "Setup > Hardware..." => Some(crate::PlaybackEngineSection::Hardware),
            "Setup > Playback Engine..." => Some(crate::PlaybackEngineSection::PlaybackEngine),
            "Setup > MIDI > MIDI Input Devices..." => Some(crate::PlaybackEngineSection::MidiInputs),
            _ => None,
        };
        if let Some(section) = section {
            app.playback_engine_section = section;
            app.playback_engine_section_request = Some(section);
        }
        return;
    }
    // The menu item asks which notes first; a programmatic call runs the command as given.
    if id == "event.select_split_notes" {
        crate::ops_windows::open_select_split(app);
        return;
    }
    if id == "audiosuite.process" {
        let p = params_for(path, id);
        app.ui.audiosuite = p.get("process").and_then(Value::as_str).map(str::to_string);
        return;
    }
    if track_preset_dialog(app, id) {
        return;
    }
    if id == "event.meter" {
        let s = app.engine.session();
        let tick = s.tempo.samples_to_ticks(s.edit.selection.start, s.sample_rate);
        let meter = s.tempo.meter_at_tick(tick);
        app.ops.time_op = "change meter".into();
        app.ops.meter_num = meter.numerator;
        app.ops.meter_den = meter.denominator;
        app.ui.show_time_ops = true;
        return;
    }
    if wants_dialog(id) && app.dialogs.open_for_command(&app.engine, id) {
        return;
    }
    if menu_only(app, id) {
        return;
    }
    let params = params_for(path, id);
    if matches!(id, "options.solo_mode" | "options.solo_mode_afl" | "options.solo_mode_pfl") {
        if wants_afl_pfl_path(app, id, &params) {
            app.dialogs.set(crate::dialogs::Dialog::AflPflPathPrompt);
        } else {
            crate::panels::io_listen_paths::solo_mode_menu(app, id, params);
        }
        return;
    }
    if !crate::dialogs::ask_to_save(app, id, &params) {
        app.run_chosen(id, params);
    }
}

/// The Time Operations window on `op`: nothing changes until Apply is pressed.
fn open_time_op(app: &mut SoundApp, op: &str) {
    app.ops.time_op = op.into();
    app.ui.show_time_ops = true;
}

/// What a menu item does that [`SoundApp::run`] cannot do for it, for a shortcut the person gave its command as well.
/// Returns true when handled.
fn menu_only(app: &mut SoundApp, id: &str) -> bool {
    match id {
        CLIP_GAIN_DIALOG_COMMAND => {
            let _ = invoke_clip_gain_dialog(app);
        }
        // Where the song starts, or how much time to insert, is chosen in the Time Operations window. A selection
        // already says how much, so Insert Time takes that.
        "event.move_song_start" => open_time_op(app, "move song start"),
        "event.insert_time" if app.engine.session().edit.selection.is_empty() => open_time_op(app, "insert"),
        // These ids only exist to open a dialog from the menu. Programmatic `app.run` refuses them.
        "ui.new_tracks_dialog" => {
            let _ = app.dialogs.open_for_command(&app.engine, "track.new");
        }
        "ui.bounce_dialog" => {
            let _ = app.dialogs.open_for_command(&app.engine, "file.bounce_mix");
        }
        // The tempo is chosen in the Tempo Operations window.
        "event.tempo_constant" => open_tempo_op(app, "constant"),
        "event.tempo_linear" => open_tempo_op(app, "linear"),
        "event.tempo_parabolic" => open_tempo_op(app, "parabolic"),
        "event.tempo_s_curve" => open_tempo_op(app, "s-curve"),
        "event.tempo_scale" => open_tempo_op(app, "scale"),
        "event.tempo_stretch" => open_tempo_op(app, "stretch"),
        "track.playlist_delete_unused" => crate::dialogs::delete_playlists::say_none(app),
        "track.freeze" => crate::freeze::start(app, json!({})),
        // Shows what the command returns in the Session Info window.
        "file.get_info" => app.ui.show_session_info = true,
        // Its dialog had no clip to show, and without one the command would reset the clips.
        "clip.elastic_properties" => app.ui.say(app.ui.language.text("Select an audio clip.").to_owned()),
        // On the notes selected in the MIDI Editor while it shows them, otherwise on the selected clips. What they
        // leave undone is said.
        "event.double_length" | "event.halve_length" => {
            let params = crate::panels::midi_editor::selected_notes(app).unwrap_or_else(|| json!({}));
            if let Ok(reply) = app.run(id, params)
                && let Some(said) = crate::panels::midi_editor::scale_result_words(&reply)
            {
                app.ui.say(said);
            }
        }
        // The amount is chosen in the MIDI Operations window.
        "event.change_velocity" => {
            app.ops.midi_op = "change velocity".into();
            app.ui.show_midi_ops = true;
        }
        // On the notes selected in the MIDI Editor while it shows them, otherwise on the selected clips.
        "event.reverse_notes" | "event.invert_pitches" => match crate::panels::midi_editor::selected_notes(app) {
            Some(selected) => {
                let _ = app.run(id, selected);
            }
            None => return false,
        },
        // Sized to the track area on screen, as from the toolbar and shortcut; Alt doesn't make it a cancel here.
        "view.zoom_toggle" => crate::edit_window::zoom_toggle_to_track_area(app),
        // How the lengths change is chosen in the MIDI Operations window.
        "event.change_duration" => {
            app.ops.midi_op = "change duration".into();
            app.ui.show_midi_ops = true;
        }
        _ => return false,
    }
    true
}

/// The Tempo Operations window on `curve`: nothing changes until Apply is pressed.
fn open_tempo_op(app: &mut SoundApp, curve: &str) {
    app.ops.tempo_curve = curve.into();
    app.ui.show_tempo_ops = true;
}

/// Keyboard shortcut for a dialog command, one that would close a modified session, or one only its menu item can do:
/// open its dialog, or do it. Returns true when handled, also when the command must wait for the take being recorded.
pub fn invoke_shortcut_dialog(app: &mut SoundApp, id: &str) -> bool {
    // Cmd+Q waits for a publication, as the menu's Quit does.
    if (id == "app.quit" && crate::bounce::defer_close(app)) || crate::work::refuses(app, id) {
        return true;
    }
    // Keys saved for one of these before it was refused (or typed into the state): the menu item says it is not available.
    if let Some(why) = not_implemented(id) {
        app.ui.say(crate::localized_format!("`{item}` isn't available yet: {why}", item = id, why = crate::localization::text(why)));
        return true;
    }
    // Record from the window asks about takes over edit-locked clips, by whichever key.
    if id == "transport.record" {
        let _ = app.record_from_window();
        return true;
    }
    // The command of an item that opens a window does so from the window command, as the menu item does.
    if let Some(window) = window_command_of(id) {
        let _ = app.run(window, json!({"value": true}));
        return true;
    }
    if id == "file.import_aaf" {
        let _ = crate::aaf_import::command(app, &json!({}));
        return true;
    }
    // AFL or PFL with no AFL/PFL path offers to open I/O Setup, as their menu items do; with one,
    // the switch says so on the status line, as theirs does.
    if wants_afl_pfl_path(app, id, &json!({})) {
        app.dialogs.set(crate::dialogs::Dialog::AflPflPathPrompt);
        return true;
    }
    if matches!(id, "options.solo_mode_afl" | "options.solo_mode_pfl") {
        crate::panels::io_listen_paths::solo_mode_menu(app, id, json!({}));
        return true;
    }
    // A command that waits for the take is greyed out in its menu; its shortcut has the engine refuse it with the
    // reason, and never reaches a dialog or the save question, which would stop the take.
    if refuse_while_recording(app, id).is_some() {
        return true;
    }
    if id == "setup.preferences" {
        if preferences_menu_enabled(app) {
            let _ = app.run(id, json!({"value": true}));
        }
        return true;
    }
    track_preset_dialog(app, id)
        || (wants_dialog(id) && app.dialogs.open_for_command(&app.engine, id))
        || menu_only(app, id)
        || crate::dialogs::ask_to_save(app, id, &json!({}))
}

/// Save Track Preset... and Recall Track Preset from File... open their own dialogs, from the menu and
/// from a key given to the command alike, rather than the plain path prompt that a command taking a
/// path opens. True when a dialog opened; Save without a Track Presets folder (the web build) is not one.
fn track_preset_dialog(app: &mut SoundApp, id: &str) -> bool {
    match id {
        "track.save_preset" => {
            let track = app.engine.target_tracks().first().copied();
            track.is_some_and(|track| crate::track_presets::open_save(app, track))
        }
        "track.load_preset" => {
            crate::track_presets::open_recall(app);
            true
        }
        _ => false,
    }
}

/// Commands that open a dialog first: the listed ones, Score Setup, and anything that needs a path.
pub(crate) fn wants_dialog(id: &str) -> bool {
    DIALOG_COMMANDS.contains(&id) || id == "file.score_setup" || crate::dialogs::takes_path(id)
}

/// Handle UI-layer commands. Returns None when `id` is not a UI command.
/// `ui.plugin_slot {track?, slot}` (track defaults to the selected one) brings the docked slot panel forward to fill that empty insert slot;
/// `{}` brings it forward aimed at no slot (an insert goes on the selected track's first free slot); `{value: false}` closes it.
fn plugin_slot_command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if p.get("value").and_then(Value::as_bool) == Some(false) {
        crate::plugin_slot::SlotPanel::close(app);
        return Ok(json!({"value": false}));
    }
    if p.get("slot").is_none_or(Value::is_null) && p.get("track").is_none() {
        // No slot: the docked panel comes forward aimed at none, inserting on the selected track's first free slot.
        crate::plugin_slot::SlotPanel::open(app, None);
        return Ok(json!({"value": true, "slot": null}));
    }
    // A track named or numbered is that track or an error, never the selection instead.
    let named = soundcraft_engine::cmd::track_param(&app.engine, "ui.plugin_slot", p, "track").map_err(|e| e.to_string())?;
    let track = match named {
        Some(t) => t,
        None => *app.engine.target_tracks().first().ok_or("ui.plugin_slot: `track` required (no track is selected)")?,
    };
    let slot = p.get("slot").and_then(Value::as_u64).and_then(|s| usize::try_from(s).ok()).ok_or("ui.plugin_slot: `slot` required")?;
    let t = app.engine.session().track(track).ok_or_else(|| format!("ui.plugin_slot: no track {}", track.0))?;
    if slot >= soundcraft_model::INSERT_SLOTS {
        return Err(format!("ui.plugin_slot: slot {slot} is out of range (0–{})", soundcraft_model::INSERT_SLOTS - 1));
    }
    if t.mixer.inserts.get(slot).is_some_and(Option::is_some) {
        return Err(format!("ui.plugin_slot: slot {slot} on {} is not empty", t.name));
    }
    crate::plugin_slot::SlotPanel::open_for(app, track, slot);
    Ok(json!({"value": true, "track": track.0, "slot": slot}))
}

/// The commands that are kept beside the window they act on: a plugin's window and thumbnail, the Video window, and Keyboard
/// Shortcuts with what it changes; and `ui.src_quality`. `None` for any other id.
fn window_command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    if id == "ui.plugin_thumbnail" {
        return Some(crate::plugin_thumbnails::command(app, p));
    }
    crate::plugin_windows::command(app, id, p)
        .or_else(|| crate::video_window::command(app, id, p))
        .or_else(|| crate::panels::keyboard_shortcuts::command(app, id, p))
        .or_else(|| (id == "ui.src_quality").then(|| src_quality_command(app, p)))
}

/// Refuses a `ui.set` patch with a quality `ui.src_quality` doesn't take. Only a quality the patch sets: a stored one
/// this build doesn't know falls back to the default instead.
fn check_src_quality(ui: &crate::UiState, patch: &Value) -> Result<(), String> {
    if patch.get("src_quality").is_some() && soundcraft_dsp::offline::SrcQuality::parse(&ui.src_quality).is_none() {
        return Err("`src_quality` is low, medium, good, better or best".into());
    }
    Ok(())
}

/// `ui.src_quality`: the Sample Rate Conversion Quality, read or set.
fn src_quality_command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    // `{quality}` sets it, through the engine's `setup.src_quality` when the engine's
    // differs (`app.run` mirrors it into this saved preference); without, it is read back.
    if let Some(v) = p.get("quality") {
        let Some(q) = v.as_str().and_then(soundcraft_dsp::offline::SrcQuality::parse) else {
            return Err("`quality` is low, medium, good, better or best".into());
        };
        if q != app.engine.src_quality()
            && let Err(e) = app.run("setup.src_quality", json!({"quality": q.id()}))
        {
            return Err(e);
        }
        app.ui.src_quality = q.id().into();
    }
    Ok(json!({"quality": crate::preferences::src_quality(&app.ui.src_quality).id()}))
}

/// Asks the Edit and Mix windows to bring `track` into view. A window only takes a request it has a row or strip
/// for: a track it can't show (a hidden one, one in a closed folder, a video track in the Mix) must not replace the
/// request that window still has waiting.
fn request_scroll_into_view(app: &mut SoundApp, track: TrackId) {
    let s = app.engine.session();
    let (edit, mix) = s.track(track).map_or((false, false), |t| (s.track_shown(t), crate::mix_window::in_mix(s, t)));
    if edit {
        app.edit_scroll_into_view = Some(track);
    }
    if mix {
        app.mix_scroll_into_view = Some(track);
    }
}

/// Whether `ui.set` may take the state `ns`: its window layouts hold, and the record offset and the input offsets are in range.
fn validate_ui(ns: &crate::UiState) -> Result<(), String> {
    crate::docking::validate(&ns.docking)?;
    crate::docking::validate_mix(&ns.mix_docking)?;
    let limit = crate::RECORD_OFFSET_LIMIT;
    if !(-limit..=limit).contains(&ns.record_offset) {
        return Err(format!("`record_offset` must be a whole number of samples within ±{limit}"));
    }
    crate::input_offsets::validate(&ns.input_offsets)
}

/// The commands that act on the MIDI inputs themselves.
fn midi_input_command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    match id {
        // From what was played on the MIDI inputs, unless a script passes the notes.
        "event.retrospective_record" if p.get("notes").is_none() => Some(app.retro_record_command(p)),
        "setup.midi_studio" => Some(crate::windows::midi_studio_command(app, p)),
        // The devices themselves, not only the session's list (#1753).
        "setup.midi_input_devices" => Some(app.midi_input_devices_command(p)),
        _ => None,
    }
}

/// `window.playback_engine`: opens or closes the window on its combined view.
fn toggle_playback_engine(app: &mut SoundApp, p: &Value) -> Value {
    let open = p.get("value").and_then(Value::as_bool).unwrap_or(!app.ui.show_playback_engine);
    app.ui.show_playback_engine = open;
    app.playback_engine_section = crate::PlaybackEngineSection::Combined;
    app.playback_engine_section_request = open.then_some(crate::PlaybackEngineSection::Combined);
    json!({"value": open})
}

/// A `ui.set` patch that opens or closes the playback engine window resets its section.
fn reset_playback_engine_section(app: &mut SoundApp, toggled: bool) {
    if toggled {
        app.playback_engine_section = crate::PlaybackEngineSection::Combined;
        app.playback_engine_section_request = None;
    }
}

/// `ui.link_record_play_faders`: no `value` reads the setting back; a `value` that is not a boolean is an error.
fn link_record_play_faders(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    match p.get("value") {
        None => {}
        Some(Value::Bool(on)) => {
            app.ui.link_record_play_faders = *on;
            app.engine.set_link_record_play_faders(*on);
        }
        Some(other) => return Err(format!("`value` must be true or false, not {other}")),
    }
    Ok(json!({"value": app.ui.link_record_play_faders}))
}

fn run_delegated_ui_command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    if let Some(r) = window_command(app, id, p) {
        return Some(r);
    }
    if matches!(id, "ui.dock" | "ui.dock.reset") {
        return Some(crate::docking::command(app, id, p));
    }
    if let Some(result) = crate::look::command(app, id, p) {
        return Some(result);
    }
    if id == "window.ui_customization" {
        return Some(crate::panels::look_window::command(app, p));
    }
    if let Some(v) = crate::extra_windows::run(app, id, p) {
        return Some(Ok(v));
    }
    match id {
        "ui.plugin_slot" => return Some(plugin_slot_command(app, p)),
        "midi.keyboard_send" => return Some(crate::windows::midi_keyboard_command(app, p)),
        "ui.audio_device" => return Some(crate::windows::audio_device_command(app, p)),
        "ui.tuner" => return Some(crate::panels::tuner::command(app, p)),
        "ui.audio_load" => return Some(crate::windows::audio_load_command(app, p)),
        // Menu clicks never get here: Setup › Playback Engine / Hardware open the window
        // (`MENU_WINDOWS`). A programmatic call applies the open device instead.
        "setup.playback_engine" | "setup.hardware" => return Some(crate::windows::setup_audio_command(app, id, p)),
        _ => {}
    }
    if let Some(r) = midi_input_command(app, id, p) {
        return Some(r);
    }
    crate::midi_editor::command(app, id, p)
}

pub fn run_ui_command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    if id == "ui.agent_settings" {
        return Some(agent_settings(app, p));
    }
    if id == "window.import_aaf" {
        return Some(crate::aaf_import::command(app, p));
    }
    if let Some(r) = run_delegated_ui_command(app, id, p) {
        return Some(r);
    }
    let toggle = |v: &mut bool| {
        *v = p.get("value").and_then(Value::as_bool).unwrap_or(!*v);
        json!({"value": *v})
    };
    let r = match id {
        "ui.midi_learn" => return Some(app.midi_learn_command(p)),
        "ui.language" => {
            let Some(tag) = p.get("language").and_then(Value::as_str) else {
                return Some(Ok(json!({"language": app.ui.language.id()})));
            };
            let Some(language) = crate::localization::Language::parse(tag) else {
                let known = crate::localization::Language::ALL.map(crate::localization::Language::id).join(", ");
                return Some(Err(format!("unknown language `{tag}` ({known})")));
            };
            app.ui.language = language;
            json!({"language": language.id()})
        }
        "app.checkForUpdates" | "help.checkForUpdates" => {
            // A Nightly launch has no in-app updater, so say where its updates come from instead of
            // reporting a check that will never run.
            if !app.update_services_allowed() {
                let message = "SoundCraft Nightly is updated by ArtCraft Launcher; this build has no update check".to_owned();
                app.ui.say(message.clone());
                return Some(Err(message));
            }
            crate::updates_ui::check(app);
            json!({})
        }
        "window.mix" => {
            app.ui.window = MainWindow::Mix;
            crate::mix_window::bring_forward(app, MainWindow::Mix);
            json!({"window": "mix"})
        }
        "window.mix_separate" => {
            let v = toggle(&mut app.ui.mix_separate);
            crate::mix_window::bring_forward(app, MainWindow::Mix);
            v
        }
        "window.plugins_separate" => {
            let on = p.get("value").and_then(Value::as_bool).unwrap_or(!app.ui.plugins_separate);
            if on && !plugins_can_separate(app) {
                return Some(Err("window.plugins_separate: this build cannot open more than one native window".into()));
            }
            toggle(&mut app.ui.plugins_separate)
        }
        "window.edit" => {
            app.ui.window = MainWindow::Edit;
            crate::mix_window::bring_forward(app, MainWindow::Edit);
            json!({"window": "edit"})
        }
        "window.toggle_mix_edit" => {
            let other = if crate::mix_window::in_front(app) { MainWindow::Edit } else { MainWindow::Mix };
            // With both on screen the main window keeps Edit, and the other one comes forward instead.
            if !app.ui.mix_separate {
                app.ui.window = other;
            }
            crate::mix_window::bring_forward(app, other);
            json!({"window": other})
        }
        "window.transport" => toggle(&mut app.ui.show_transport),
        "window.big_counter" => toggle(&mut app.ui.show_big_counter),
        "window.memory_locations" => toggle(&mut app.ui.show_memory_locations),
        "window.undo_history" => toggle(&mut app.ui.show_undo_history),
        "window.plugins" => {
            let shown = toggle(&mut app.ui.show_plugins);
            if app.ui.show_plugins {
                app.plugin_manager.opened();
            }
            shown
        }
        "window.plugin_browser" => {
            let shown = toggle(&mut app.ui.show_plugin_browser);
            if app.ui.show_plugin_browser {
                // Opened from the menu, not a slot: a pick goes to the selected track, not a slot it was opened for.
                app.plugin_browser.target = None;
                app.plugin_browser.opened();
            }
            shown
        }
        "window.clip_list" | "window.clip_list_view" => toggle(&mut app.ui.show_clip_list),
        "view.clip_list_files" | "view.clip_list_clips" => match crate::panels::switch_clip_list_kind(app, id, p) {
            Ok(shown) => shown,
            Err(error) => return Some(Err(error)),
        },
        "window.track_list" => toggle(&mut app.ui.show_tracks_list),
        "window.narrow_mix" => toggle(&mut app.ui.narrow_mix),
        "file.import_audio.cancel" => {
            let busy = app.imports.busy();
            crate::import::cancel_imports(app);
            json!({"cancelled": busy})
        }
        "session.open.cancel" => json!({"cancelled": crate::opening::cancel(app)}),
        "window.session_info" => toggle(&mut app.ui.show_session_info),
        "window.audio_health" => {
            app.audio_health_report = None;
            toggle(&mut app.ui.show_audio_health)
        }
        "window.about" => toggle(&mut app.ui.show_about),
        "window.midi_editor" => {
            let shown = toggle(&mut app.ui.show_midi_editor);
            crate::midi_editor::patterns::close_name_if_hidden(app);
            shown
        }
        "window.midi_front" => {
            app.ui.show_midi_editor = true;
            app.ui.reveal_midi_editor = true;
            // The editor lives in the Edit layout, as for `window.step_grid`.
            if !app.ui.mix_separate {
                app.ui.window = MainWindow::Edit;
            }
            json!({"value": true})
        }
        "window.midi_back" => {
            app.ui.show_midi_editor = false;
            crate::midi_editor::patterns::close_name(app);
            json!({})
        }
        "window.automation" => toggle(&mut app.ui.show_automation),
        "window.clip_effects" | "window.clip_effects_dock" => toggle(&mut app.ui.show_clip_effects),
        "window.search" => toggle(&mut app.ui.show_search),
        "window.score" => toggle(&mut app.ui.show_score),
        "window.beat_detective" => toggle(&mut app.ui.show_beat_detective),
        "window.tempo_ops" => toggle(&mut app.ui.show_tempo_ops),
        "window.time_ops" => toggle(&mut app.ui.show_time_ops),
        "window.midi_ops" => toggle(&mut app.ui.show_midi_ops),
        "window.input_quantize" => toggle(&mut app.ui.show_input_quantize),
        "window.rtp" => toggle(&mut app.ui.show_rtp),
        "window.midi_track_offsets" => toggle(&mut app.ui.show_midi_offsets),
        "window.playback_engine" => toggle_playback_engine(app, p),
        // The engine catalog already exposes this command. Handling it here keeps the menu,
        // control channel and scripted callers on the same public command id.
        "setup.preferences" => return Some(preferences_command(app, p)),
        "window.io_setup" => toggle(&mut app.ui.show_io_setup),
        "window.color_palette" => toggle(&mut app.ui.show_color_palette),
        "window.color_palette_hold" => {
            let was = app.ui.color_palette_hold;
            let r = toggle(&mut app.ui.color_palette_hold);
            // `value` sets rather than flips; setting the state it is already in keeps the held colour.
            if app.ui.color_palette_hold != was {
                app.ui.color_palette_held = if app.ui.color_palette_hold { crate::panels::palette_target_color(app) } else { None };
            }
            r
        }
        "window.disk_usage" => toggle(&mut app.ui.show_disk_usage),
        "window.tuner" => toggle(&mut app.ui.show_tuner),
        "window.system_usage" => toggle(&mut app.ui.show_system_usage),
        "window.task_manager" => toggle(&mut app.ui.show_task_manager),
        "window.metadata" => toggle(&mut app.ui.show_metadata),
        "window.event_list" => toggle(&mut app.ui.show_event_list),
        "window.midi_keyboard" => toggle(&mut app.ui.show_midi_keyboard),
        // The Step Sequencer is a view of the MIDI Editor: open the editor on it (or, with `value: false`, go back to the piano roll).
        "window.step_grid" => {
            let on = p.get("value").and_then(Value::as_bool).unwrap_or(true);
            if let Err(error) = app.run("midi.editor_view", json!({"view": if on { "step_grid" } else { "piano_roll" }})) {
                return Some(Err(error));
            }
            if on {
                app.ui.show_midi_editor = true;
                app.ui.reveal_midi_editor = true;
                app.ui.focus_step_grid = true;
                // The editor lives in the Edit layout; a separate Mix window leaves the Edit window as it is.
                if !app.ui.mix_separate {
                    app.ui.window = MainWindow::Edit;
                }
            }
            json!({"value": on})
        }
        "window.workspace" | "window.workspace_presets" | "window.workspace_sounds" | "window.workspace_front" => {
            app.ui.show_workspace = true;
            crate::panels::workspace::after_command(app);
            json!({"value": true})
        }
        "window.workspace_close" => {
            app.ui.show_workspace = false;
            crate::panels::workspace::after_command(app);
            json!({"value": false})
        }
        "window.configurations" => toggle(&mut app.ui.show_configurations),
        "window.config_new" | "window.config_update" => {
            if let Err(error) = crate::docking::validate(&app.ui.docking).and_then(|()| crate::docking::validate_mix(&app.ui.mix_docking)) {
                return Some(Err(error));
            }
            let mut snap = app.ui.clone();
            snap.configurations.clear();
            snap.loopback_profile = None;
            snap.docking_version = crate::docking::LAYOUT_VERSION;
            let v = serde_json::to_value(&snap).unwrap_or_default();
            if id == "window.config_update" && !app.ui.configurations.is_empty() {
                if let Some(last) = app.ui.configurations.last_mut() {
                    last.1 = v;
                }
            } else {
                let n = app.ui.configurations.len() + 1;
                app.ui.configurations.push((format!("Configuration {n}"), v));
            }
            json!({"configurations": app.ui.configurations.len()})
        }
        "window.arrange_tile" | "window.arrange_tile_h" | "window.arrange_tile_v" | "window.arrange_cascade" => {
            if let Err(error) = crate::docking::arrange(app) {
                app.ui.say(crate::localized_format!("Panel windows could not be arranged: {error}", error = error));
            }
            app.arrange_request = true;
            json!({})
        }
        "window.universe" => toggle(&mut app.ui.show_universe),
        "window.video_universe" => toggle(&mut app.ui.show_video_universe),
        "window.close" | "window.hide_floating" => {
            app.ui.show_transport = false;
            app.ui.show_big_counter = false;
            app.ui.show_memory_locations = false;
            app.ui.show_undo_history = false;
            app.ui.show_plugins = false;
            app.ui.show_plugin_browser = false;
            app.ui.show_plugin_slot = false;
            app.plugin_slot.bump_target_gen();
            app.ui.show_session_info = false;
            app.ui.show_audio_health = false;
            app.ui.show_tuner = false;
            app.ui.show_preferences = false;
            crate::preferences::discard_drafts(app);
            app.ui.show_automation = false;
            app.ui.show_midi_offsets = false;
            app.ui.show_input_quantize = false;
            app.extra.show_loudness = false;
            app.close_all_plugin_windows();
            app.ui.output_window = None;
            app.ui.audiosuite = None;
            json!({})
        }
        "view.mix_section" => {
            let sec = p.get("section").and_then(Value::as_str).unwrap_or("");
            match sec {
                // Every view in the menu that is available; All and Minimal are actions, not views.
                "all" => {
                    app.ui.mix_views =
                        mix_view_labels().map(mix_section_id).filter(|id| !matches!(*id, "all" | "minimal" | "")).map(ToString::to_string).collect()
                }
                "minimal" => app.ui.mix_views.clear(),
                "" => return Some(Err("`section` required".into())),
                // Object routing isn't implemented: the view would show a switch that changes nothing heard.
                "object" => return Some(Err("the Object view isn't available yet: object routing isn't implemented".into())),
                s => {
                    if app.ui.mix_views.iter().any(|v| v == s) {
                        app.ui.mix_views.retain(|v| v != s);
                    } else {
                        app.ui.mix_views.push(s.to_string());
                    }
                }
            }
            json!({"mix_views": app.ui.mix_views})
        }
        "view.scroll_into_view" => {
            // `track` (id or name), else the first selected track: the palette passes no params.
            let track = match soundcraft_engine::cmd::track_param(&app.engine, id, p, "track") {
                Ok(Some(t)) => t,
                Ok(None) => match app.engine.session().edit.selected_tracks.first() {
                    Some(t) => *t,
                    None => return Some(Err("view.scroll_into_view: pass `track` or select a track".into())),
                },
                Err(e) => return Some(Err(e.to_string())),
            };
            // `reveal`: a hidden track, or one in a closed folder, is shown first, so there is a row to scroll to.
            if p.get("reveal").and_then(Value::as_bool) == Some(true)
                && let Err(e) = app.run("track.reveal", json!({"track": track.0}))
            {
                return Some(Err(e.to_string()));
            }
            request_scroll_into_view(app, track);
            json!({"track": track.0})
        }
        "view.mix_find" | "view.mix_spill" => return Some(crate::mix_window::find_command(app, id, p)),
        "ui.new_tracks_dialog" => {
            return Some(Err("ui.new_tracks_dialog opens a dialog from the menu only; call track.new with parameters".into()));
        }
        "ui.bounce_dialog" => {
            return Some(Err("ui.bounce_dialog opens a dialog from the menu only; call file.bounce_mix with a path".into()));
        }
        "ui.theme" => {
            let Some(mode) = p.get("mode").and_then(Value::as_str) else {
                return Some(Ok(json!({"mode": app.ui.theme.id()})));
            };
            let Some(mode) = crate::theme::ThemeMode::parse(mode) else {
                return Some(Err(format!("unknown theme `{mode}` (system, light or dark)")));
            };
            app.ui.theme = mode;
            json!({"mode": mode.id()})
        }
        "ui.plugin_skin" => return Some(crate::skin::command(app, p)),
        "ui.reverb_advanced" => {
            match p.get("value") {
                None => {}
                Some(Value::Bool(value)) => app.ui.reverb_advanced = *value,
                Some(_) => return Some(Err("`value` must be true or false".to_string())),
            }
            json!({"value": app.ui.reverb_advanced})
        }
        "ui.plugin_display" => return Some(crate::skin::display_command(app, p)),
        "ui.reduce_visual_effects" => {
            let Some(mode) = p.get("mode").and_then(Value::as_str) else {
                return Some(Ok(json!({"mode": app.ui.reduce_visual_effects.id()})));
            };
            let Some(mode) = crate::preferences::ReduceVisualEffects::parse(mode) else {
                return Some(Err(format!("unknown visual-effects mode `{mode}` (never, playback or always)")));
            };
            app.ui.reduce_visual_effects = mode;
            json!({"mode": mode.id()})
        }
        "ui.midi_output_compensation" => return Some(app.midi_output_compensation_command(p)),
        "ui.insert_slots" => {
            let layout = match p.get("layout") {
                None => return Some(Ok(json!({"layout": app.ui.insert_slots.id()}))),
                Some(Value::String(layout)) => layout.as_str(),
                Some(other) => return Some(Err(format!("insert slots layout must be the string \"sections\" or \"list\", not {other}"))),
            };
            let Some(layout) = crate::mix_window::InsertLayout::parse(layout) else {
                return Some(Err(format!("unknown insert slots layout `{layout}` (sections or list)")));
            };
            app.ui.insert_slots = layout;
            json!({"layout": layout.id()})
        }
        "ui.undo_levels" => {
            if let Some(levels) = p.get("levels").and_then(Value::as_u64) {
                app.ui.undo_levels = usize::try_from(levels).unwrap_or(64).clamp(1, 64);
                app.engine.set_history_limit(app.ui.undo_levels);
            }
            json!({"levels": app.ui.undo_levels})
        }
        "ui.sends_default" => {
            // No `level` reads the value back; a `level` that is not a string is an error, so
            // `{"level": 0}` cannot look like it set 0 dB while changing nothing.
            let level = match p.get("level") {
                None => return Some(Ok(json!({"level": app.ui.sends_default.id()}))),
                Some(Value::String(level)) => level.as_str(),
                Some(other) => return Some(Err(format!("send default must be the string \"-inf\" or \"0\", not {other}"))),
            };
            let Some(level) = crate::preferences::SendsDefault::parse(level) else {
                return Some(Err(format!("unknown send default `{level}` (-inf or 0)")));
            };
            app.ui.sends_default = level;
            json!({"level": level.id()})
        }
        "ui.f11_wait_for_note" => {
            // No `value` reads the setting back.
            match p.get("value") {
                None => {}
                Some(Value::Bool(on)) => app.ui.f11_wait_for_note = *on,
                Some(other) => return Some(Err(format!("value must be true or false, not {other}"))),
            }
            json!({"value": app.ui.f11_wait_for_note})
        }
        "ui.link_record_play_faders" => return Some(link_record_play_faders(app, p)),
        "ui.loop_record_new_playlists" => {
            // No `value` reads the setting back; a `value` that is not a boolean is an error.
            match p.get("value") {
                None => {}
                Some(Value::Bool(value)) => app.ui.loop_record_new_playlists = *value,
                Some(other) => return Some(Err(format!("`value` must be true or false, not {other}"))),
            }
            json!({"value": app.ui.loop_record_new_playlists})
        }
        "ui.set" if p.get("loopback_profile").is_some() => {
            return Some(Err("Save a measured loopback profile through ui.audio_device.".into()));
        }
        "ui.set" => match serde_json::to_value(&app.ui) {
            Ok(mut cur) => {
                if let (Some(obj), Some(patch)) = (cur.as_object_mut(), p.as_object()) {
                    for (k, v) in patch {
                        obj.insert(k.clone(), v.clone());
                    }
                }
                match serde_json::from_value::<crate::UiState>(cur) {
                    Ok(mut ns) => {
                        if let Err(error) = validate_ui(&ns)
                            .and_then(|()| crate::panels::keyboard_shortcuts::check_state(app, &mut ns, p))
                            .and_then(|()| check_src_quality(&ns, p))
                        {
                            return Some(Err(error));
                        }
                        #[cfg(any(unix, windows))]
                        if ns.media_catalog != app.engine.media_catalog {
                            match ns.media_catalog.clone().replacing(&app.engine.media_catalog) {
                                Ok(settings) => app.engine.set_media_catalog(settings),
                                Err(error) => return Some(Err(error.to_string())),
                            }
                            app.media.forget();
                            app.audio_health_report = None;
                            // Also a drive it learned: saved now, as `media.configure` does.
                            app.recent_changed = true;
                        }
                        crate::look::check_state(app, &mut ns, p.get("look_id").is_some());
                        let closed_preferences = app.ui.show_preferences && !ns.show_preferences;
                        crate::docking::cancel_replaced_state(app, &ns);
                        // Only a patch that opens or closes the window resets its section.
                        let toggled_playback_engine = app.ui.show_playback_engine != ns.show_playback_engine;
                        // The palette's Hold and what it colours aren't saved with the settings, so the round trip
                        // drops them; keep them across the patch.
                        // So is whether the tuner is open.
                        let tuner = app.ui.show_tuner;
                        let palette = (app.ui.color_palette_hold, app.ui.color_palette_held, app.ui.color_palette_target, app.ui.color_palette_item);
                        // Not a setting, so not in `cur`: the command whose error the status line shows.
                        let status_error = app.ui.status_error.take();
                        crate::panels::keyboard_shortcuts::put_state(app, ns, p);
                        app.ui.status_error = status_error;
                        #[cfg(any(unix, windows))]
                        {
                            app.ui.media_catalog = app.engine.media_catalog.clone();
                        }
                        (app.ui.color_palette_hold, app.ui.color_palette_held, app.ui.color_palette_target, app.ui.color_palette_item) = palette;
                        app.ui.show_tuner = tuner;
                        crate::panels::workspace::after_command(app);
                        reset_playback_engine_section(app, toggled_playback_engine);
                        app.ui.undo_levels = app.ui.undo_levels.clamp(1, 64);
                        app.engine.set_history_limit(app.ui.undo_levels);
                        app.engine.set_link_record_play_faders(app.ui.link_record_play_faders);
                        // At once, so a sampler load later in the same batch converts at it.
                        app.sync_src_quality();
                        // The list is newest first, so this keeps the newest, as `recent::note` does.
                        app.ui.recent_sessions.truncate(crate::dialogs::recent::MAX_RECENT);
                        if closed_preferences {
                            crate::preferences::discard_drafts(app);
                        }
                        json!({"ui": app.ui})
                    }
                    Err(e) => return Some(Err(format!("bad ui state: {e}"))),
                }
            }
            Err(e) => return Some(Err(e.to_string())),
        },
        _ => return None,
    };
    Some(Ok(r))
}

/// Parity including UI-layer commands.
pub fn parity() -> Value {
    let extra = ui_aliases();
    catalog::parity_with(&extra)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, SoundApp};

    /// One Record mode at a time: choosing Loop Record or Punch Recording from the Options menu
    /// clears the other's check mark, and choosing Destructive Record, TrackPunch or
    /// DestructivePunch clears both.
    #[test]
    fn record_mode_check_marks_are_exclusive() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let marks = |app: &SoundApp| {
            [("Options > Loop Record", "options.loop_record"), ("Options > QuickPunch", "options.quickpunch")]
                .map(|(path, id)| item_state(app, path, Some(id)).1)
        };
        app.run("options.loop_record", serde_json::json!({})).unwrap();
        assert_eq!(marks(&app), [true, false]);
        app.run("options.quickpunch", serde_json::json!({})).unwrap();
        assert_eq!(marks(&app), [false, true]);
        app.run("options.loop_record", serde_json::json!({})).unwrap();
        assert_eq!(marks(&app), [true, false]);
        for id in ["options.destructive_record", "options.trackpunch", "options.destructive_punch"] {
            app.run("options.quickpunch", serde_json::json!({"value": true})).unwrap();
            app.run(id, serde_json::json!({})).unwrap();
            assert_eq!(marks(&app), [false, false], "{id}");
        }
    }

    #[test]
    fn settings_menu_follows_the_platform() {
        let aliases = ui_aliases();
        for mac in [true, false] {
            let roots = menu_tree(mac);
            let setup = roots.iter().find(|node| node.path == "Setup").unwrap();
            let settings: Vec<_> =
                setup.children.iter().filter(|node| command_for_path(&node.path, &aliases).as_deref() == Some("setup.preferences")).collect();
            if mac {
                assert!(settings.is_empty(), "the application menu already opens Settings");
            } else {
                assert_eq!(settings.len(), 1, "Setup must keep Settings reachable");
                assert_eq!(settings[0].label, "Settings...");
            }
        }
    }

    /// Options › Solo Mode ticks the solo mode and the latch choice in effect, and picking one of
    /// them leaves the other alone. Momentary isn't available. AFL and PFL are always there; with
    /// no AFL/PFL path, picking one offers to open I/O Setup and the mode stays.
    #[test]
    fn solo_mode_menu_ticks_the_choices_in_effect_and_keeps_them_apart() {
        const SIP: &str = "Options > Solo Mode > SIP (Solo In Place)";
        const XOR: &str = "Options > Solo Mode > X-OR (Cancels Previous Solo)";
        const LATCH: &str = "Options > Solo Mode > Latch";
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let state = |app: &SoundApp, path: &str| item_state(app, path, Some("options.solo_mode"));
        let ticked = |app: &SoundApp| [SIP, XOR, LATCH].map(|p| state(app, p).1);
        assert_eq!(ticked(&app), [true, false, true], "a new session: SIP and Latch");
        invoke_menu(&mut app, "options.solo_mode", XOR);
        assert_eq!(ticked(&app), [true, true, false]);
        invoke_menu(&mut app, "options.solo_mode", SIP);
        assert_eq!(ticked(&app), [true, true, false], "picking SIP keeps X-OR");
        invoke_menu(&mut app, "options.solo_mode", LATCH);
        assert_eq!(ticked(&app), [true, false, true]);
        const AFL: &str = "Options > Solo Mode > AFL (After Fader Listen)";
        const PFL: &str = "Options > Solo Mode > PFL (Pre Fader Listen)";
        const MOMENTARY: &str = "Options > Solo Mode > Momentary";
        assert_eq!(state(&app, MOMENTARY), (false, false), "Momentary: disabled, never ticked");
        assert!(says_not_available_yet(MOMENTARY, None), "hovering says it isn't available yet");
        let id = |path: &str| command_for_path(path, &ui_aliases()).expect("a command");
        let state = |app: &SoundApp, path: &str| item_state(app, path, Some(&id(path)));
        for path in [AFL, PFL] {
            assert_eq!(state(&app, path), (true, false), "{path}: enabled, not ticked, without a path");
            assert!(!says_not_available_yet(path, Some(&id(path))));
            invoke_menu(&mut app, &id(path), path);
            assert_eq!(app.dialogs.open_name(), Some("afl_pfl_path_prompt"), "{path}: offers to open I/O Setup");
            assert_eq!(app.engine.session().edit.solo_mode, "sip", "{path}: the mode stays");
            app.dialogs.open = None;
        }
        assert!(![SIP, XOR, LATCH].iter().any(|p| says_not_available_yet(p, None)));
        app.run("setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        assert!(state(&app, AFL).0 && state(&app, PFL).0, "enabled with a path");
        invoke_menu(&mut app, &id(AFL), AFL);
        assert_eq!([SIP, AFL, PFL].map(|p| state(&app, p).1), [false, true, false]);
        invoke_menu(&mut app, &id(PFL), PFL);
        assert_eq!([SIP, AFL, PFL].map(|p| state(&app, p).1), [false, false, true]);
        // With the path gone the mode in effect is SIP, and the tick says so.
        app.run("setup.afl_pfl_path", json!({"path": null})).unwrap();
        assert_eq!([SIP, AFL, PFL].map(|p| state(&app, p).1), [true, false, false]);
    }

    /// The Window menu's extra check rows can be clicked, and their tick follows what a click did:
    /// the macOS menu bar shows them from this state alone.
    #[test]
    fn window_toggle_rows_are_enabled_and_their_tick_follows_a_click() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert!(WINDOW_TOGGLES.iter().any(|(command, _)| *command == "window.mix_separate"));
        for (command, label) in WINDOW_TOGGLES {
            assert!(UI_COMMANDS.iter().any(|(id, name, ..)| id == command && name == label), "{command}: a UI command of that name");
            let before = item_state(&app, "", Some(command));
            assert!(before.0, "{command}: enabled");
            app.run(command, json!({})).unwrap();
            assert_eq!(item_state(&app, "", Some(command)), (true, !before.1), "{command}: a click flips the tick");
            app.run(command, json!({})).unwrap();
            assert_eq!(item_state(&app, "", Some(command)), before, "{command}: and a second click flips it back");
        }
    }

    /// Preferences menu entries follow transport safety and the modal window locks every menu.
    #[test]
    fn preferences_menu_state_tracks_transport_and_modality() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert!(item_state(&app, "Setup > Preferences...", Some("setup.preferences")).0);

        app.engine.transport.playing = true;
        assert!(!item_state(&app, "Setup > Preferences...", Some("setup.preferences")).0);
        app.engine.transport.playing = false;
        app.engine.transport.recording = true;
        assert!(!item_state(&app, "Setup > Preferences...", Some("setup.preferences")).0);

        app.engine.transport.recording = false;
        app.ui.show_preferences = true;
        assert!(!item_state(&app, "Setup > Preferences...", Some("setup.preferences")).0);
        assert!(!item_state(&app, "Window > About", Some("window.about")).0);
        assert!(!item_state(&app, "File > Save Session", Some("session.save")).0);
    }

    /// Options › MIDI Thru is on by default and its check mark follows the option.
    #[test]
    fn the_midi_thru_menu_item_shows_whether_thru_is_on() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert!(item_state(&app, "Options > MIDI Thru", Some("options.midi_thru")).1);
        app.run("options.midi_thru", json!({})).unwrap();
        assert!(!item_state(&app, "Options > MIDI Thru", Some("options.midi_thru")).1);
    }

    /// A Nightly launch has no in-app updater: the command says where its updates come from instead
    /// of reporting a check that can never run, whichever surface (menu, palette, automation) sent it.
    #[test]
    fn a_nightly_launch_refuses_the_update_check_command() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        // Stable, the tests' launch identity, still queues the check.
        assert!(app.run("app.checkForUpdates", json!({})).is_ok());

        app.set_update_services_for_test(false);
        let refused = app.run("app.checkForUpdates", json!({}));
        let message = refused.unwrap_err();
        assert!(message.contains("ArtCraft Launcher"), "unexpected refusal: {message}");
        assert_eq!(app.ui.status, message);
        assert!(app.run("help.checkForUpdates", json!({})).is_err());
    }

    /// Re-selecting Preferences through either menu keeps its modal window open.
    #[test]
    fn preferences_menu_always_opens_instead_of_toggling() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        invoke_menu(&mut app, "setup.preferences", "Setup > Preferences...");
        assert!(app.ui.show_preferences);
        invoke_menu(&mut app, "setup.preferences", "Setup > Preferences...");
        assert!(app.ui.show_preferences);
    }

    /// Picking Sample Rate Conversion Quality in Search opens Preferences on the page that sets it,
    /// and leaves the quality as it was.
    #[test]
    fn search_src_quality_opens_preferences_on_processing() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let before = app.ui.src_quality.clone();
        invoke_menu(&mut app, "ui.src_quality", "");
        assert!(app.ui.show_preferences);
        assert_eq!(app.ui.preferences_page, crate::preferences::PreferencesPage::Processing);
        assert_eq!(app.ui.src_quality, before);
    }

    /// Search can't open Preferences for Sample Rate Conversion Quality while the Preferences menu
    /// is disabled by playback or recording.
    #[test]
    fn search_src_quality_follows_the_preferences_transport_guard() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.engine.transport.playing = true;
        invoke_menu(&mut app, "ui.src_quality", "");
        assert!(!app.ui.show_preferences);
        app.engine.transport.playing = false;
        app.engine.transport.recording = true;
        invoke_menu(&mut app, "ui.src_quality", "");
        assert!(!app.ui.show_preferences);
    }

    /// Generic UI-state updates clamp and immediately synchronize the engine history limit.
    #[test]
    fn ui_set_synchronizes_undo_levels_immediately() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());

        let result = app.run("ui.set", json!({"undo_levels": 0})).unwrap();
        assert_eq!(result["ui"]["undo_levels"], 1);
        assert_eq!((app.ui.undo_levels, app.engine.history_limit), (1, 1));

        let result = app.run("ui.set", json!({"undo_levels": 100})).unwrap();
        assert_eq!(result["ui"]["undo_levels"], 64);
        assert_eq!((app.ui.undo_levels, app.engine.history_limit), (64, 64));
    }

    /// The Sends Default to preference reads back, takes -inf or 0, and rejects anything else.
    #[test]
    fn sends_default_sets_reads_and_rejects_unknown_levels() {
        use crate::preferences::SendsDefault;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert_eq!(app.run("ui.sends_default", json!({})).unwrap(), json!({"level": "-inf"}));
        assert_eq!(app.run("ui.sends_default", json!({"level": "0"})).unwrap(), json!({"level": "0"}));
        assert_eq!(app.ui.sends_default, SendsDefault::Unity);
        assert!(app.run("ui.sends_default", json!({"level": "-6"})).is_err());
        assert_eq!(app.ui.sends_default, SendsDefault::Unity, "a rejected level changes nothing");
        assert_eq!(app.run("ui.sends_default", json!({"level": "-inf"})).unwrap(), json!({"level": "-inf"}));
        assert_eq!(app.ui.sends_default, SendsDefault::NegativeInfinity, "switching back to −∞ dB works");
        assert!(!app.engine.is_dirty(), "a preference is not a document edit");
    }

    /// A `level` that is present but not a string is an error, not a read-back: `{"level": 0}` must
    /// not look like it set 0 dB while changing nothing.
    #[test]
    fn sends_default_rejects_a_non_string_level() {
        use crate::preferences::SendsDefault;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        for bad in [json!(0), json!(null), json!(false), json!(["0"])] {
            assert!(app.run("ui.sends_default", json!({"level": bad})).is_err(), "{bad} accepted");
            assert_eq!(app.ui.sends_default, SendsDefault::NegativeInfinity, "{bad} changed the setting");
        }
    }

    #[test]
    fn link_record_play_faders_sets_reads_and_rejects_non_booleans() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert_eq!(app.run("ui.link_record_play_faders", json!({})).unwrap(), json!({"value": false}));
        assert_eq!(app.run("ui.link_record_play_faders", json!({"value": true})).unwrap(), json!({"value": true}));
        assert!(app.engine.link_record_play_faders());
        for bad in [json!("yes"), json!(1)] {
            assert!(app.run("ui.link_record_play_faders", json!({"value": bad})).is_err(), "{bad} accepted");
            assert!(app.ui.link_record_play_faders, "{bad} changed the setting");
        }
        app.run("ui.set", json!({"link_record_play_faders": false})).unwrap();
        assert!(!app.engine.link_record_play_faders(), "ui.set reaches the engine too");
    }

    /// `ui.set` takes the same `-inf` and `0` as `ui.sends_default`, and a bad value changes nothing.
    #[test]
    fn ui_set_takes_the_same_sends_default_levels() {
        use crate::preferences::SendsDefault;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let result = app.run("ui.set", json!({"sends_default": "0"})).unwrap();
        assert_eq!((result["ui"]["sends_default"].clone(), app.ui.sends_default), (json!("0"), SendsDefault::Unity));
        let result = app.run("ui.set", json!({"sends_default": "-inf"})).unwrap();
        assert_eq!((result["ui"]["sends_default"].clone(), app.ui.sends_default), (json!("-inf"), SendsDefault::NegativeInfinity));
        app.run("ui.set", json!({"sends_default": "0"})).unwrap();
        for bad in [json!("unity"), json!("-6"), json!(0)] {
            assert!(app.run("ui.set", json!({"sends_default": bad})).is_err(), "{bad} accepted");
            assert_eq!(app.ui.sends_default, SendsDefault::Unity, "{bad} changed the setting");
        }
    }

    /// `ui.set` takes the same qualities as `ui.src_quality`, and an unknown one changes nothing.
    #[test]
    fn ui_set_rejects_an_unknown_src_quality() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.src_quality = "best".into();
        for bad in ["fastest", "", "Best"] {
            let err = app.run("ui.set", json!({"src_quality": bad, "undo_levels": 7})).unwrap_err();
            assert!(err.contains("low, medium, good, better or best"), "{bad}: {err}");
            assert_eq!((app.ui.src_quality.as_str(), app.ui.undo_levels), ("best", 64), "{bad} changed the settings");
        }
        // A stored quality this build doesn't know does not block other changes.
        app.ui.src_quality = "ultra".into();
        app.run("ui.set", json!({"undo_levels": 7})).unwrap();
        assert_eq!((app.ui.src_quality.as_str(), app.ui.undo_levels), ("ultra", 7));
    }

    /// `ui.src_quality` and `ui.set` set this app's engine, which imports convert at, without
    /// modifying the session; `setup.src_quality` run by an agent or script is kept in the saved
    /// preference too.
    #[test]
    fn src_quality_commands_set_the_engine_and_the_preference_together() {
        use soundcraft_dsp::offline::SrcQuality;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert_eq!(app.engine.src_quality(), SrcQuality::Better);
        assert_eq!(app.run("ui.src_quality", json!({"quality": "low"})).unwrap()["quality"], "low");
        assert_eq!((app.ui.src_quality.as_str(), app.engine.src_quality()), ("low", SrcQuality::Low));
        app.run("ui.set", json!({"src_quality": "best"})).unwrap();
        assert_eq!((app.ui.src_quality.as_str(), app.engine.src_quality()), ("best", SrcQuality::Best));
        assert!(app.run("ui.set", json!({"src_quality": "fastest"})).is_err());
        assert_eq!(app.engine.src_quality(), SrcQuality::Best, "a refused quality changes nothing");
        assert_eq!(app.run("setup.src_quality", json!({"quality": "good"})).unwrap()["quality"], "good");
        assert_eq!((app.ui.src_quality.as_str(), app.engine.src_quality()), ("good", SrcQuality::Good));
        assert!(!app.engine.is_dirty() && !app.engine.can_undo(), "a preference is not an edit of the session");
    }

    /// An app given saved preferences at start converts at their quality from the first import;
    /// a quality this build doesn't know converts at the default.
    #[test]
    fn an_app_started_from_saved_preferences_converts_at_their_quality() {
        use soundcraft_dsp::offline::SrcQuality;
        for (saved, engine) in [("low", SrcQuality::Low), ("best", SrcQuality::Best), ("ultra", SrcQuality::Better)] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            app.set_ui_state(serde_json::from_value(json!({"src_quality": saved})).unwrap());
            assert_eq!(app.ui.src_quality, saved);
            assert_eq!(app.engine.src_quality(), engine, "{saved}");
        }
    }

    fn recent_paths(count: usize) -> Vec<String> {
        (0..count).map(|i| format!("{i}.scraft")).collect()
    }

    /// `ui.set` keeps the newest `MAX_RECENT` recent sessions, in order, and answers with that list.
    #[test]
    fn ui_set_keeps_at_most_ten_recent_sessions() {
        use crate::dialogs::recent::MAX_RECENT;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        for count in [MAX_RECENT + 1, 1000] {
            let result = app.run("ui.set", json!({"recent_sessions": recent_paths(count)})).unwrap();
            assert_eq!(app.ui.recent_sessions, recent_paths(MAX_RECENT), "{count} entries: the first ten, in order");
            assert_eq!(result["ui"]["recent_sessions"], json!(recent_paths(MAX_RECENT)), "{count} entries: the answer shows the kept list");
        }
    }

    /// A list within the limit, an empty one included, is stored as given.
    #[test]
    fn ui_set_leaves_a_recent_list_within_the_limit_alone() {
        use crate::dialogs::recent::MAX_RECENT;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        for count in [MAX_RECENT, MAX_RECENT - 1, 1, 0] {
            let result = app.run("ui.set", json!({"recent_sessions": recent_paths(count)})).unwrap();
            assert_eq!(app.ui.recent_sessions, recent_paths(count), "{count} entries");
            assert_eq!(result["ui"]["recent_sessions"], json!(recent_paths(count)), "{count} entries");
        }
    }

    /// Capping the list does not drop the other fields of the same call.
    #[test]
    fn ui_set_applies_other_fields_beside_a_capped_recent_list() {
        use crate::dialogs::recent::MAX_RECENT;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let result = app.run("ui.set", json!({"recent_sessions": recent_paths(25), "undo_levels": 7})).unwrap();
        assert_eq!((app.ui.recent_sessions.len(), app.ui.undo_levels, app.engine.history_limit), (MAX_RECENT, 7, 7));
        assert_eq!(result["ui"]["undo_levels"], 7);
        // A call that does not name the list leaves it as it was.
        app.run("ui.set", json!({"undo_levels": 9})).unwrap();
        assert_eq!(app.ui.recent_sessions, recent_paths(MAX_RECENT));
    }

    /// A list that is not an array of strings is refused, however long, and nothing changes.
    #[test]
    fn ui_set_refuses_a_recent_list_of_the_wrong_type() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("ui.set", json!({"recent_sessions": recent_paths(3), "undo_levels": 7})).unwrap();
        let numbers: Vec<u32> = (0..25).collect();
        for bad in [json!("a.scraft"), json!(5), json!(null), json!({"0": "a.scraft"}), json!(["a.scraft", 5]), json!(numbers)] {
            let error = app.run("ui.set", json!({"recent_sessions": bad, "undo_levels": 20})).unwrap_err();
            assert!(error.starts_with("bad ui state"), "{bad}: {error}");
            assert_eq!((app.ui.recent_sessions.clone(), app.ui.undo_levels), (recent_paths(3), 7), "{bad} changed the state");
        }
    }

    /// #864: in the Track menu, greyed out until two mono audio tracks are selected.
    #[test]
    fn the_track_menu_merges_two_selected_mono_tracks() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let track = tree().into_iter().find(|n| n.path == "Track").unwrap();
        let item = track.children.iter().find(|n| n.label == "Merge into Stereo").expect("the menu lists it");
        let id = command_for_path(&item.path, &[]).expect("it runs a command");
        for (tracks, on) in [(vec!["Kick"], false), (vec!["Kick", "Pad"], false), (vec!["Kick", "Snare"], true)] {
            app.engine.execute("edit.select", &json!({"tracks": tracks})).unwrap();
            assert_eq!(item_state(&app, &item.path, Some(&id)).0, on, "{tracks:?}");
        }
        let before = app.engine.session().tracks.len();
        invoke_menu(&mut app, &id, &item.path);
        assert_eq!(app.engine.session().tracks.len(), before + 1);
    }

    #[test]
    fn mix_view_aliases_are_allocated_once() {
        let first = ui_aliases();
        let second = ui_aliases();
        let a = first.iter().find(|(path, _)| path.contains("Mix Window Views > All")).map(|(path, _)| *path).unwrap();
        let b = second.iter().find(|(path, _)| path.contains("Mix Window Views > All")).map(|(path, _)| *path).unwrap();
        assert!(std::ptr::eq(a, b));
        assert_eq!(
            first.iter().filter(|(path, _)| path.contains("Mix Window Views")).count(),
            11 + INSERT_SECTIONS.len(),
            "every Mix Window View but the unavailable Object view"
        );
    }

    #[test]
    fn programmatic_dialog_commands_stay_closed_and_the_menu_opens_them() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let err = app.run("ui.new_tracks_dialog", json!({})).unwrap_err();
        assert!(err.contains("track.new"), "{err}");
        let err = app.run("ui.bounce_dialog", json!({})).unwrap_err();
        assert!(err.contains("file.bounce_mix"), "{err}");
        assert!(app.dialogs.open_name().is_none());

        invoke_menu(&mut app, "ui.new_tracks_dialog", "Track > New...");
        assert_eq!(app.dialogs.open_name(), Some("new_tracks"));
        app.dialogs.open = None;
        invoke_menu(&mut app, "ui.bounce_dialog", "File > Bounce Mix...");
        assert_eq!(app.dialogs.open_name(), Some("bounce"));
    }

    /// #1623: both are in the Edit menu and move the selected clip from there.
    #[test]
    fn the_edit_menu_moves_a_clip_to_the_next_track_and_back() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
        app.engine.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
        let edit = tree().into_iter().find(|n| n.path == "Edit").unwrap();
        for (label, track) in [("Move to Track Below", "Snare"), ("Move to Track Above", "Kick")] {
            let item = edit.children.iter().find(|n| n.label == label).expect("the menu lists it");
            let id = command_for_path(&item.path, &[]).expect("it runs a command");
            invoke_menu(&mut app, &id, &item.path);
            let at = app.engine.session().find_clip(clip).unwrap().0;
            assert_eq!(app.engine.session().track(at).unwrap().name, track, "{label}");
        }
    }

    #[test]
    fn save_asks_for_a_path_until_the_session_has_one() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        invoke_menu(&mut app, "session.save", "File > Save Session");
        assert!(matches!(&app.dialogs.open, Some(crate::dialogs::Dialog::PathPrompt { cmd, .. }) if cmd == "session.save_as"));
        app.dialogs.open = None;
        assert!(invoke_shortcut_dialog(&mut app, "session.save"));
        app.dialogs.open = None;

        let dir = std::env::temp_dir().join(format!("soundcraft-save-{}", std::process::id()));
        let path = dir.join("Song.scraft");
        app.run("session.save_as", json!({"path": path.to_string_lossy()})).unwrap();
        app.run("track.new", json!({})).unwrap();
        assert!(!invoke_shortcut_dialog(&mut app, "session.save"));
        invoke_menu(&mut app, "session.save", "File > Save Session");
        assert!(app.dialogs.open.is_none());
        assert!(!app.engine.is_dirty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A change saved for the engine twin of a window command (the keys were given before they were refused) opens the
    /// window, as the menu item does; one for a command whose feature is not built says so and runs nothing.
    #[test]
    fn keys_saved_for_a_windows_twin_open_the_window_and_for_an_unbuilt_feature_say_so() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert!(!app.ui.show_playback_engine && !app.ui.show_time_ops && !app.ui.show_beat_detective);
        for id in ["setup.hardware", "event.time_ops_window", "event.beat_detective"] {
            assert!(invoke_shortcut_dialog(&mut app, id), "{id}");
        }
        assert!(app.ui.show_playback_engine && app.ui.show_time_ops && app.ui.show_beat_detective);

        let before = app.engine.session().edit.flag("options.midi_live_mode");
        assert!(invoke_shortcut_dialog(&mut app, "options.midi_live_mode"));
        assert!(app.ui.status.contains("isn't available yet"), "{}", app.ui.status);
        assert_eq!(app.engine.session().edit.flag("options.midi_live_mode"), before, "nothing ran");
    }

    #[test]
    fn track_instrument_menu_targets_the_selected_instrument_track() {
        let mut e = soundcraft_engine::Engine::default();
        let audio = e.execute("track.new", &json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
        assert_eq!(instrument_track(e.session()), None);
        let inst = e.execute("track.new", &json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("edit.select", &json!({"tracks": [audio]})).unwrap();
        assert_eq!(instrument_track(e.session()), None, "an audio track has no instrument");
        e.execute("edit.select", &json!({"tracks": [audio, inst]})).unwrap();
        assert_eq!(instrument_track(e.session()).map(|t| t.0), Some(inst));
    }

    /// A MIDI track has an instrument of its own to pick, as in the Mix window. Selected together with an instrument
    /// track it plays, the menu stays with that one, wherever the two are.
    #[test]
    fn track_instrument_menu_targets_a_midi_track_when_no_instrument_track_is_selected() {
        let mut e = soundcraft_engine::Engine::default();
        let [above, inst, below] =
            ["midi", "instrument", "midi"].map(|kind| e.execute("track.new", &json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
        for (selected, target) in [(vec![above], above), (vec![below], below), (vec![above, below], above), (vec![above, inst, below], inst)] {
            e.execute("edit.select", &json!({"tracks": selected})).unwrap();
            assert_eq!(instrument_track(e.session()).map(|t| t.0), Some(target), "selected: {selected:?}");
        }
    }

    #[test]
    fn audiosuite_sci_fi_opens_the_ring_modulator() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        invoke_menu(&mut app, "audiosuite.process", "AudioSuite > Modulation > Sci-Fi");
        assert_eq!(app.ui.audiosuite.as_deref(), Some("ring_mod"));
        let info = soundcraft_dsp::plugin_info("ring_mod").unwrap();
        assert!(info.audiosuite && info.category == soundcraft_dsp::Category::Modulation);
    }

    #[test]
    fn offline_menu_uses_own_names_and_keeps_legacy_dispatch() {
        for (path, process) in AUDIOSUITE {
            assert_eq!(command_for_path(path, &ui_aliases()).as_deref(), Some("audiosuite.process"));
            assert_eq!(params_for(path, "audiosuite.process")["process"], *process);
            if DEFERRED_LABELS.contains(path) {
                continue;
            }
            if let Some(info) = soundcraft_dsp::plugin_info(process) {
                assert_eq!(display_menu_label(path, "ignored"), info.name);
            }
        }
        let tree = tree();
        let offline = tree.iter().find(|node| node.path == "AudioSuite").unwrap();
        assert_eq!(offline.label, "AudioSuite");
        let dynamics = offline.children.iter().find(|node| node.path == "AudioSuite > Dynamics").unwrap();
        assert_eq!(dynamics.children.iter().filter(|node| node.label == "Compressor/Limiter").count(), 1);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let command = command_for_path("Event > Beat Detective", &ui_aliases()).unwrap();
        invoke_menu(&mut app, &command, "Event > Beat Detective");
        assert!(app.ui.show_beat_detective);
        for (path, expected) in [
            ("AudioSuite > Pitch Shift > Vari-Fi", "Speed Ramp"),
            ("AudioSuite > Harmonic > Lo-Fi", "Bit Crusher"),
            ("Track > ARA Plugins > Melodyne", "No ARA plug-ins"),
            ("Options > Activate HEAT", "Activate Analog Saturation"),
        ] {
            assert_eq!(display_menu_label(path, path.rsplit(" > ").next().unwrap()), expected);
        }
    }

    /// Leaves deferred to RFC-0029 keep the catalog's own name in the menu, next to the processor
    /// that implements them: the rename waits, and no catalog item is dropped in the meantime.
    #[test]
    fn deferred_leaves_keep_their_catalog_names() {
        fn labels<'a>(nodes: &'a [MenuNode], path: &str) -> Vec<&'a str> {
            for node in nodes {
                if node.path == path {
                    return node.children.iter().map(|child| child.label.as_str()).collect();
                }
                let found = labels(&node.children, path);
                if !found.is_empty() {
                    return found;
                }
            }
            Vec::new()
        }
        let tree = tree();
        let pitch_shift = labels(&tree, "AudioSuite > Pitch Shift");
        assert!(pitch_shift.contains(&"Pitch Shift"), "{pitch_shift:?}");
        assert!(pitch_shift.contains(&"Pitch Shift Legacy"), "{pitch_shift:?}");
        assert!(pitch_shift.contains(&"Time Stretch"), "the Time Shift item keeps our processor name: {pitch_shift:?}");
        let other = labels(&tree, "AudioSuite > Other");
        assert!(other.contains(&"Time Compression Expansion"), "{other:?}");
        for path in DEFERRED_LABELS {
            assert!(AUDIOSUITE.iter().any(|(key, _)| key == path), "{path}");
            assert_eq!(display_menu_label(path, "kept"), "kept", "{path}");
        }
    }

    fn retired_feature_label(label: &str) -> Option<&'static str> {
        let lower = label.to_lowercase();
        [
            "beat detective",
            "x-form",
            "quickpunch",
            "ableton link",
            "pro tools search",
            "pro tools projects",
            "melodyne",
            "heat",
            "eq3",
            "bf-76",
            "dyn3",
            "maxim",
            "pitch ii",
            "vari-fi",
            "d-verb",
            "mod delay iii",
            "sci-fi",
            "eleven lite",
            "lo-fi",
            "recti-fi",
            "sansamp psa-1",
        ]
        .into_iter()
        // Whole labels or words: Maximizer is our processor, not the retired Maxim name.
        .find(|retired| {
            lower.match_indices(retired).any(|(start, token)| {
                let before = lower[..start].chars().next_back();
                let after = lower[start + token.len()..].chars().next();
                before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
            })
        })
    }

    #[test]
    fn retired_labels_stay_out_of_rendered_menus_and_public_registries() {
        fn check(nodes: &[MenuNode]) {
            for node in nodes {
                assert_eq!(retired_feature_label(&node.label), None, "{}: {}", node.path, node.label);
                check(&node.children);
            }
        }
        check(&tree());
        for (_, label, _, _) in UI_COMMANDS {
            assert_eq!(retired_feature_label(label), None, "UI command: {label}");
        }
        for command in soundcraft_engine::cmd::command_specs() {
            assert_eq!(retired_feature_label(command.label), None, "{}: {}", command.id, command.label);
        }
        for plugin in soundcraft_dsp::plugins() {
            assert_eq!(retired_feature_label(plugin.name), None, "{}: {}", plugin.id, plugin.name);
            assert_eq!(retired_feature_label(plugin.short_name), None, "{}: {}", plugin.id, plugin.short_name);
        }
        // The guard only checks built-in display values. Paths, processor ids and user text stay unchanged.
        assert!(AUDIOSUITE.iter().any(|(path, _)| *path == "AudioSuite > Harmonic > Lo-Fi"));
        assert!(soundcraft_dsp::plugin_info("lofi").is_some());
        assert_eq!(soundcraft_engine::feature_names::display_label("A future descriptive feature"), "A future descriptive feature");
    }

    /// A placeholder keeps the incumbent's catalog place with an honest label, and is never
    /// interactive: `item_state` refuses it however enabled its command would be.
    #[test]
    fn feature_placeholders_stay_disabled_with_honest_labels() {
        fn leaf<'a>(nodes: &'a [MenuNode], path: &str) -> Option<&'a MenuNode> {
            for node in nodes {
                if node.path == path && node.children.is_empty() {
                    return Some(node);
                }
                if let Some(found) = leaf(&node.children, path) {
                    return Some(found);
                }
            }
            None
        }
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let tree = tree();
        for (path, label) in [
            ("View > Transport > Ableton Link", "Tempo Sync"),
            ("Track > ARA Plugins > Melodyne", "No ARA plug-ins"),
            ("Clip > ARA Plugins > Melodyne", "No ARA plug-ins"),
            ("View > Mix Window Views > HEAT", "Analog Saturation"),
            ("Options > Activate HEAT", "Activate Analog Saturation"),
        ] {
            assert!(catalog::is_placeholder(path), "{path} is not listed as a placeholder");
            let node = leaf(&tree, path).unwrap_or_else(|| panic!("placeholder missing from the menu: {path}"));
            assert_eq!(node.label, label, "{path}");
            let id = command_for_path(path, &ui_aliases());
            assert!(!item_state(&app, path, id.as_deref()).0, "{path} must stay disabled");
        }
        // The flag command behind Tempo Sync is still registered (ids stay), only its menu item is a
        // placeholder: nothing claims a synchronization protocol we do not implement.
        assert!(soundcraft_engine::find_command("view.transport_ableton_link").is_some());
    }

    /// Our own Window leaves resolve to their commands, so they draw enabled and open their windows.
    #[test]
    fn the_plugin_manager_leaf_opens_the_manager() {
        let tree = tree();
        let window = tree.iter().find(|n| n.path == "Window").expect("Window menu");
        let leaf = window.children.iter().find(|n| n.label == "Plugin Manager").expect("Plugin Manager in the Window menu");
        assert_eq!(command_for_path(&leaf.path, &ui_aliases()).as_deref(), Some("window.plugins"));
    }

    /// Object routing isn't implemented, so the Object view is not available: its menu item is
    /// disabled and the command refuses it instead of showing a switch that changes nothing heard.
    #[test]
    fn object_view_is_not_available() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let path = "View > Mix Window Views > Object";
        assert!(!item_state(&app, path, command_for_path(path, &ui_aliases()).as_deref()).0);
        let comments = "View > Mix Window Views > Comments";
        assert!(item_state(&app, comments, command_for_path(comments, &ui_aliases()).as_deref()).0, "other views stay available");
        let before = app.ui.mix_views.clone();
        assert!(run_ui_command(&mut app, "view.mix_section", &json!({"section": "object"})).is_some_and(|r| r.is_err()));
        assert_eq!(app.ui.mix_views, before);
        assert!(says_not_available_yet(path, None), "the disabled Object item says why on hover");
        assert!(!says_not_available_yet(comments, None));
    }

    /// A View or Options switch whose setting no code reads keeps its place in the menu, disabled,
    /// and says on hover that it isn't available yet, instead of taking a click that changes nothing.
    #[test]
    fn a_switch_that_nothing_uses_is_disabled_in_the_menu() {
        fn leaves(nodes: &[MenuNode], out: &mut Vec<String>) {
            for n in nodes {
                if n.children.is_empty() {
                    out.push(n.path.clone());
                }
                leaves(&n.children, out);
            }
        }
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut paths = Vec::new();
        leaves(&tree(), &mut paths);
        let command = |path: &str| command_for_path(path, &ui_aliases());
        for (id, _) in NOT_IMPLEMENTED.iter().filter(|(_, why)| *why == UNUSED) {
            let path = paths.iter().find(|p| command(p).as_deref() == Some(id)).unwrap_or_else(|| panic!("{id} has lost its menu item"));
            assert!(!item_state(&app, path, Some(id)).0, "{path} can be chosen");
            assert!(says_not_available_yet(path, Some(id)), "{path} doesn't say why it is disabled");
        }
        // Named here, not only read from the list (#1895, #1896, #1917, #1918).
        for path in [
            "View > Other Displays > MIDI Input Display",
            "Options > MIDI Live Mode",
            "Options > Dynamic Transport",
            "View > Transport > Synchronization",
        ] {
            assert!(paths.iter().any(|p| p == path), "{path}");
            assert!(!item_state(&app, path, command(path).as_deref()).0, "{path} can be chosen");
        }
        assert!(item_state(&app, "View > Transport > Counters", Some("view.transport_counters")).0, "a switch that works stays available");
    }

    /// The window's list and the engine's help name the same switches, so an agent that reads the
    /// help and a person who opens the menu are told the same.
    #[test]
    fn the_switches_the_window_disables_are_those_whose_help_says_nothing_uses_them() {
        use std::collections::BTreeSet;
        let listed: BTreeSet<&str> = NOT_IMPLEMENTED.iter().filter(|(_, why)| *why == UNUSED).map(|(id, _)| *id).collect();
        let said: BTreeSet<&str> = soundcraft_engine::command_specs().iter().filter(|c| c.params.contains(UNUSED)).map(|c| c.id).collect();
        assert_eq!(listed, said);
    }

    /// Next and Previous Marker would end a take, so their menu items are off while one is recorded.
    #[test]
    fn marker_steps_are_off_while_recording() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        for path in ["Event > Go to Next Marker", "Event > Go to Previous Marker"] {
            let id = command_for_path(path, &ui_aliases());
            app.engine.transport.recording = false;
            assert!(item_state(&app, path, id.as_deref()).0, "{path}");
            app.engine.transport.recording = true;
            assert!(!item_state(&app, path, id.as_deref()).0, "{path}");
        }
    }

    /// #2895: three marker switches changed nothing you see, so their menu items are off and say so.
    #[test]
    fn marker_options_that_do_nothing_are_not_available() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("options.markers_follow_edit", &json!({"value": true})).unwrap();
        let app = SoundApp::new(engine, None, Services::default());
        let state = |path: &str| item_state(&app, path, command_for_path(path, &ui_aliases()).as_deref());
        for path in ["Options > Markers Follow Edit", "View > Marker Displays > Folder Lines", "View > Marker Displays > Ruler Lane Color"] {
            let id = command_for_path(path, &ui_aliases()).expect(path);
            assert_eq!(state(path), (false, false), "{path}");
            assert!(says_not_available_yet(path, Some(&id)), "{path} says why on hover");
            assert!(unavailable(&id, path).is_some(), "`ui.menu.invoke` refuses {path}");
            assert!(unavailable(&id, "").is_some(), "and by its command alone");
        }
        for path in ["View > Marker Displays > Track Lane", "View > Marker Displays > Track Lane Color"] {
            assert!(state(path).0, "{path} works, so it stays available");
        }
        assert_eq!(unavailable("view.mix_section", ""), None, "the other Mix views work");
    }

    /// There is no Disk Allocation window, and the bare command only reads the folders: the menu
    /// item is disabled and `ui.menu.invoke` says why, by its command or its menu path, instead of
    /// doing nothing.
    #[test]
    fn disk_allocation_is_not_available() {
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let path = "Setup > Disk Allocation...";
        let id = command_for_path(path, &ui_aliases()).expect("Disk Allocation has a command");
        assert!(!item_state(&app, path, Some(&id)).0);
        assert!(says_not_available_yet(path, Some(&id)), "the disabled item says why on hover");
        assert!(unavailable(&id, path).is_some_and(|why| why.contains("no window")));
        assert!(unavailable(&id, "").is_some_and(|why| why.contains("no window")), "the command alone is refused too");
    }

    /// Views › All turns on every view the menu offers, leaves the unavailable ones off, and
    /// reports what it turned on.
    #[test]
    fn all_mix_views_turns_on_every_available_view() {
        fn children<'a>(nodes: &'a [MenuNode], path: &str) -> Option<&'a [MenuNode]> {
            nodes.iter().find_map(|n| if n.path == path { Some(n.children.as_slice()) } else { children(&n.children, path) })
        }
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let tree = tree();
        let views = children(&tree, "View > Mix Window Views").expect("the Mix Window Views menu");
        let all = "View > Mix Window Views > All";
        invoke_menu(&mut app, &command_for_path(all, &ui_aliases()).expect("All has a command"), all);
        let shown = app.ui.mix_views.clone();
        let (mut on, mut off) = (0, 0);
        for leaf in views.iter().filter(|n| !n.path.ends_with("> All") && !n.path.ends_with("> Minimal")) {
            let id = command_for_path(&leaf.path, &ui_aliases());
            let (enabled, checked) = item_state(&app, &leaf.path, id.as_deref());
            assert_eq!(checked, enabled, "{}: All should show exactly the available views", leaf.path);
            if enabled {
                on += 1;
            } else {
                off += 1;
            }
        }
        assert!(on > 7, "more views than the old fixed list: {on}");
        assert!(off > 0, "the unavailable views stay off");
        // A script's All, from Minimal, turns on the same views and reports them.
        app.ui.mix_views.clear();
        let reported = run_ui_command(&mut app, "view.mix_section", &json!({"section": "all"})).expect("a UI command").expect("All runs");
        assert_eq!(reported["mix_views"], json!(shown), "the result lists what the menu's All shows");
        assert!(!shown.iter().any(|v| v == "object"), "All leaves the unavailable Object view off: {shown:?}");
    }

    /// If two menu items ran a command with the same parameters, one of them wouldn't do what it says.
    #[test]
    fn no_two_menu_items_do_the_same() {
        let extra = ui_aliases();
        let mut seen = std::collections::BTreeMap::new();
        for path in catalog::catalog() {
            let Some(id) = command_for_path(path, &extra) else { continue };
            // Several items may lead to one window or stand for one of our processors, and Solo Mode has its own issue (#2718).
            if id.starts_with("window.") || matches!(id.as_str(), "audiosuite.process" | "options.solo_mode") {
                continue;
            }
            let params = params_for(path, &id).to_string();
            if let Some(other) = seen.insert((id, params), path) {
                panic!("`{other}` and `{path}` do the same");
            }
        }
    }

    #[test]
    fn display_guard_rejects_retired_labels_without_rejecting_own_processors() {
        for label in ["Beat Detective", "QuickPunch", "Activate HEAT", "BF-76", "Dyn3 De-Esser", "Lo-Fi"] {
            assert!(retired_feature_label(label).is_some(), "{label}");
        }
        // Deferred to RFC-0029: these keep the incumbent's label, so the guard must allow them.
        for label in [
            "Offline Processing",
            "AudioSuite",
            "Beat Analysis",
            "Elastic Audio",
            "Elastic Properties",
            "TrackPunch",
            "Pitch Shift Legacy",
            "Time Compression Expansion",
            "Rendered (High Quality)",
            "Maximizer",
            "Bit Crusher",
            "Room Reverb",
        ] {
            assert_eq!(retired_feature_label(label), None, "{label}");
        }
    }
}
