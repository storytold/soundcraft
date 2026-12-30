//! The user's preferences (Setup › Preferences): kept for the app, not the session. Every value is a number: a check is 0
//! or 1, a choice the place of its option. The app keeps them with its other settings and hands them to the engine, whose
//! commands follow them.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Check(bool),
    /// The options, and which one it is until another is chosen.
    Choice(&'static [&'static str], usize),
    Number {
        default: f64,
        min: f64,
        max: f64,
        step: f64,
        unit: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pref {
    /// Its name in the settings file and in `ui.preference`.
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
}

impl Pref {
    pub fn default(&self) -> f64 {
        match self.kind {
            Kind::Check(on) => f64::from(u8::from(on)),
            Kind::Choice(_, at) => at as f64,
            Kind::Number { default, .. } => default,
        }
    }

    /// `v` as this preference can be.
    fn bounded(&self, v: f64) -> Option<f64> {
        if !v.is_finite() {
            return None;
        }
        Some(match self.kind {
            Kind::Check(_) => f64::from(u8::from(v != 0.0)),
            Kind::Choice(options, _) => v.round().clamp(0.0, options.len().saturating_sub(1) as f64),
            Kind::Number { min, max, .. } => v.clamp(min, max),
        })
    }
}

const fn check(key: &'static str, label: &'static str, on: bool) -> Pref {
    Pref { key, label, kind: Kind::Check(on) }
}

const fn choice(key: &'static str, label: &'static str, options: &'static [&'static str]) -> Pref {
    Pref { key, label, kind: Kind::Choice(options, 0) }
}

const fn number(key: &'static str, label: &'static str, [default, min, max, step]: [f64; 4], unit: &'static str) -> Pref {
    Pref { key, label, kind: Kind::Number { default, min, max, step, unit } }
}

/// The equalizers and the dynamics a new track can start with, as offered and by plugin id; the first is none.
pub const EQS: [&str; 3] = ["None", "Parametric EQ", "EQ 7-Band"];
const EQ_IDS: [&str; 3] = ["", "clap:com.hamelatoire.parametric-eq", "eq_7band"];
pub const DYNAMICS: [&str; 4] = ["None", "Compressor", "Gate", "Limiter"];
const DYNAMICS_IDS: [&str; 4] = ["", "clap:com.hamelatoire.compressor", "clap:com.hamelatoire.gate", "clap:com.hamelatoire.limiter"];
const SLOTS: &[&str] = &["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
const HOLDS: &[&str] = &["3 Seconds", "Infinite", "None"];
/// The fade shapes, as [`soundcraft_model::FadeShape::from_id`] takes them in lower case.
const SHAPES: &[&str] = &["Equal Power", "Linear", "S-Curve", "Exponential", "Logarithmic"];
pub const METERS: &[&str] =
    &["Sample Peak", "Linear", "RMS", "VU", "Digital VU", "PPM Digital", "PPM EBU", "PPM DIN", "PPM Nordic", "PPM BBC", "K-12", "K-14", "K-20"];

/// Every preference the window offers.
pub const PREFS: &[Pref] = &[
    // Display
    check("track_numbers_with_hidden", "Track Position Numbers Stay with Hidden Tracks", true),
    check("opening_animation", "Opening Animation", true),
    check("tool_tips", "Function Tool Tips", true),
    number("tool_tip_delay", "Tool Tip Delay", [0.4, 0.0, 5.0, 0.1], "s"),
    number("edit_length", "Edit Window Default Length", [0.0, 0.0, 36_000.0, 5.0], "s"),
    choice("plugin_menus", "Organize Plugin Menus By", &["Manufacturer", "Category", "Category & Manufacturer", "Name"]),
    check("note_velocity_colors", "MIDI Note Color Shows Velocity", true),
    choice("track_colors", "Default Track Color Coding", &["Track Number", "Track Type", "None"]),
    choice("clip_colors", "Default Clip Color Coding", &["Track Color", "Clip", "None"]),
    check("dashboard_after_close", "Show Dashboard After Closing a Session", false),
    check("marker_random_colors", "Randomize Marker Color Upon Creation", false),
    check("pinned_auto", "Auto-Adjust Pinned Area for Tracks", false),
    choice("pinned_height", "Track Height While Pinned", &["No Change", "Micro", "Mini", "Small", "Medium", "Large"]),
    // Operation
    check("scrub_moves_insertion", "Edit Insertion Follows Scrub and Shuttle", false),
    number("step_seconds", "Back/Forward Amount", [0.0, 0.0, 600.0, 0.5], "s"),
    check("wind_latch", "Latch Fast Forward and Rewind", false),
    number("wind_speed", "Custom Fast Forward/Rewind Speed", [300.0, 150.0, 3200.0, 50.0], "%"),
    check("wind_audio", "Audio During Fast Forward and Rewind", true),
    choice("arm_buttons", "Record Enable Buttons", &["Latch", "One Track at a Time"]),
    check("arm_automation", "Enable Automation in Record", true),
    check("link_record_faders", "Link Record and Play Faders", true),
    check("mute_armed_stopped", "Mute Record-Armed Tracks While Stopped", false),
    check("track_record_lock", "Audio Track Record Lock", true),
    check("transport_record_lock", "Transport Record Lock", false),
    check("disarm_input", "Disable Input Monitoring when Disarming a Track", false),
    check("backups", "Enable Session File Auto Backup", true),
    number("backups_kept", "Keep Most Recent Session Backups", [10.0, 1.0, 100.0, 1.0], ""),
    number("backup_minutes", "Backup Every", [5.0, 1.0, 120.0, 1.0], "min"),
    check("wheel_snaps", "Mouse Wheel Scrolling Snaps to Track", false),
    number("auto_fade_ms", "Clip Auto Fade In/Out Length", [0.0, 0.0, 10.0, 0.5], "ms"),
    // Editing
    number("gain_nudge_db", "Clip Gain Nudge Value", [1.0, 0.1, 6.0, 0.1], "dB"),
    choice("number_keys", "Number Keys 1–5 Control", &["Nothing", "Zoom Presets", "Edit Tools"]),
    choice("audio_double_click", "Double-Clicking an Audio Clip Opens", &["Audio Editor", "Name Dialog", "Spectral Editor", "Nothing"]),
    choice("fade_in_shape", "Default Fade In", SHAPES),
    choice("fade_out_shape", "Default Fade Out", SHAPES),
    choice("crossfade_shape", "Default Crossfade", SHAPES),
    check("fade_corners", "Smart Tool Fade Adjustment", true),
    check("tick_tracks", "New Tracks Default to Tick Timebase", false),
    choice("playlists_at", "Add New Playlists", &["At Bottom", "At Top"]),
    choice("zoom_toggle_height", "Track Height", &["Fit to Window", "Large", "Extreme", "No Change"]),
    check("zoom_toggle_horizontal", "Horizontal Zoom to the Selection", true),
    check("zoom_toggle_clears", "Remove Range Selection after Zooming In", false),
    check("recall_marker_track", "Recall Memory Location at Original Track", false),
    // Mixing
    choice("default_eq", "Default EQ", &EQS),
    Pref { key: "default_eq_slot", label: "Default EQ Insert Slot", kind: Kind::Choice(SLOTS, 0) },
    choice("default_dynamics", "Default Dynamics", &DYNAMICS),
    Pref { key: "default_dynamics_slot", label: "Default Dynamics Insert Slot", kind: Kind::Choice(SLOTS, 1) },
    check("edit_follows_selection", "Edit Window Follows Selection", false),
    check("mix_follows_selection", "Mix Window Follows Selection", false),
    check("thin_after_pass", "Smooth and Thin Data after Pass", false),
    Pref { key: "thin_degree", label: "Degree of Thinning", kind: Kind::Choice(&["Slight", "Moderate", "Strong", "Maximum"], 1) },
    choice("after_write", "After Write Pass, Switch To", &["Latch", "Touch", "Read", "No Change"]),
    number("match_ms", "Automation Match Time", [250.0, 0.0, 5000.0, 10.0], "ms"),
    number("fold_surround", "New Session Surround to Stereo", [0.0, -60.0, 12.0, 0.5], "dB"),
    number("fold_height", "New Session Height to Stereo", [0.0, -60.0, 12.0, 0.5], "dB"),
    number("fold_center", "New Session Center to Stereo", [-3.0, -60.0, 12.0, 0.5], "dB"),
    check("fold_lfe", "New Session Includes LFE in Fold Down", false),
    choice("fold_matrix", "New Session Fold Down", &["Lo/Ro", "Lt/Rt"]),
    number("fold_51", "New Session Surround to 5.1", [0.0, -60.0, 12.0, 0.5], "dB"),
    number("fold_71", "New Session Surround to 7.1", [0.0, -60.0, 12.0, 0.5], "dB"),
    // Metering
    check("meters_linked", "Track and Master Meter Types Linked", true),
    choice("track_meters", "Track Meters", METERS),
    choice("master_meters", "Master Meters", METERS),
    number("meter_decay", "Decay", [26.0, 5.0, 200.0, 1.0], "dB/s"),
    number("meter_high", "Color Break High", [-3.0, -20.0, 0.0, 1.0], "dB"),
    number("meter_low", "Color Break Low", [-12.0, -60.0, -1.0, 1.0], "dB"),
    choice("peak_hold", "Peak Hold", HOLDS),
    Pref { key: "clip_hold", label: "Clip Indication", kind: Kind::Choice(HOLDS, 1) },
    // Processing
    choice("handles", "Default Handle Length", &["None", "Length", "Whole File"]),
    number("handle_seconds", "Handle Length", [2.0, 0.0, 60.0, 0.1], "s"),
    check("import_copies", "Automatically Copy Files on Import", true),
    choice("elastic_method", "Default Elastic Audio Method", &["Polyphonic", "Rhythmic", "Monophonic"]),
    // MIDI
    check("close_range_on_open", "Remove Range Selection after Opening a MIDI or Score Editor", false),
    check("click_in_new_sessions", "Automatically Create Click Track in New Sessions", false),
    choice("midi_double_click", "Double-Clicking a MIDI Clip Opens", &["MIDI Editor", "Score Editor", "Name Dialog", "Nothing"]),
    choice("middle_c", "Middle C", &["C3", "C4", "C5"]),
    // Synchronization
    check("machine_chases", "Machine Chases Memory Location", false),
    check("machine_follows_edit", "Machine Follows Edit Insertion and Scrub", false),
    number("sync_delay_frames", "Delay before Locking to Timecode", [0.0, 0.0, 120.0, 1.0], "frames"),
];

/// The preference named `key`.
pub fn pref(key: &str) -> Option<&'static Pref> {
    PREFS.iter().find(|p| p.key == key)
}

/// The values the user changed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Prefs(BTreeMap<String, f64>);

impl Prefs {
    /// The value of a preference; 0 for a name there is none of.
    pub fn number(&self, key: &str) -> f64 {
        let Some(p) = pref(key) else {
            debug_assert!(false, "no preference {key}");
            return 0.0;
        };
        self.0.get(key).and_then(|v| p.bounded(*v)).unwrap_or_else(|| p.default())
    }

    pub fn on(&self, key: &str) -> bool {
        self.number(key) != 0.0
    }

    pub fn choice(&self, key: &str) -> usize {
        self.number(key) as usize
    }

    /// Sets a preference, held to what it can be. False for one there isn't, or a value that is no number.
    pub fn set(&mut self, key: &str, v: f64) -> bool {
        let Some((p, v)) = pref(key).and_then(|p| Some((p, p.bounded(v)?))) else { return false };
        if v == p.default() {
            self.0.remove(key);
        } else {
            self.0.insert(key.to_string(), v);
        }
        true
    }

    /// The shape a new fade takes: the `key` names which preference.
    pub fn fade(&self, key: &str) -> soundcraft_model::FadeShape {
        let name = SHAPES.get(self.choice(key)).map(|s| s.to_lowercase()).unwrap_or_default();
        soundcraft_model::FadeShape::from_id(&name).unwrap_or(soundcraft_model::FadeShape::EqualPower)
    }

    /// The plugins a new track starts with, and the insert slot of each.
    pub fn first_inserts(&self) -> impl Iterator<Item = (usize, &'static str)> {
        let of = |ids: &'static [&'static str], key: &str, slot: &str| (self.choice(slot), ids.get(self.choice(key)).copied().unwrap_or(""));
        let eq = of(&EQ_IDS, "default_eq", "default_eq_slot");
        let dynamics = of(&DYNAMICS_IDS, "default_dynamics", "default_dynamics_slot");
        [eq, dynamics].into_iter().filter(|(_, id)| !id.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_held_to_what_a_preference_can_be() {
        let mut names: Vec<_> = PREFS.iter().map(|p| p.key).collect();
        names.sort_unstable();
        assert!(names.windows(2).all(|n| n[0] != n[1]), "each has a name of its own");
        let mut prefs = Prefs::default();
        assert_eq!((prefs.on("tool_tips"), prefs.number("backup_minutes")), (true, 5.0));
        assert!(
            prefs.set("backup_minutes", 1e9) && prefs.set("playlists_at", 7.0) && !prefs.set("nothing", 1.0) && !prefs.set("tool_tips", f64::NAN)
        );
        assert_eq!((prefs.number("backup_minutes"), prefs.choice("playlists_at")), (120.0, 1));
        // A settings file by hand, or of another version.
        let read: Prefs = serde_json::from_str(r#"{"middle_c": 99, "gone": 3}"#).unwrap();
        assert_eq!(read.choice("middle_c"), 2);
        for key in ["fade_in_shape", "fade_out_shape", "crossfade_shape"] {
            for (at, shape) in SHAPES.iter().enumerate() {
                prefs.set(key, at as f64);
                assert_eq!(Some(prefs.fade(key)), soundcraft_model::FadeShape::from_id(&shape.to_lowercase()), "{shape}");
            }
        }
    }
}
