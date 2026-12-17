//! The Options settings an undo step keeps from each of its ends, so Undo and Redo move only the
//! settings the step itself changed.

use soundcraft_model::EditState;
use soundcraft_time::Samples;

/// The flags of the `options.*` toggles in `cmd/setup_more.rs`.
const FLAGS: [&str; 10] = [
    "options.destructive_punch",
    "options.transport_online",
    "options.dynamic_transport",
    "options.marker_target_follows_first_selected_track",
    "options.midi_thru",
    "options.auto_spot_clips",
    "options.edit_tool_mode_keyboard_lock",
    "options.calibration_mode",
    "options.midi_live_mode",
    "options.low_latency_monitoring",
];

/// `to` when the step changed the setting (`from` → `to`) and it is still as the step left it,
/// otherwise `now`.
fn pick<'a, T: PartialEq>(to: &'a T, from: &T, now: &'a T) -> &'a T {
    if to != from && now == from { to } else { now }
}

macro_rules! options {
    ($($field:ident: $ty:ty),* $(,)?) => {
        /// The settings the `options.*` commands change.
        #[derive(Debug, Clone, PartialEq)]
        pub(crate) struct Options {
            $($field: $ty,)*
            flags: [bool; FLAGS.len()],
        }

        impl Options {
            pub(crate) fn of(ed: &EditState) -> Self {
                Options { $($field: ed.$field.clone(),)* flags: FLAGS.map(|f| ed.flag(f)) }
            }

            pub(crate) fn apply(&self, ed: &mut EditState) {
                $(ed.$field.clone_from(&self.$field);)*
                for (f, on) in FLAGS.iter().zip(self.flags) {
                    ed.set_flag(f, on);
                }
            }

            /// The settings after Undo or Redo of a step from `from` to `self`: each as it is
            /// `now`, except one the step changed that is still as the step left it, which moves
            /// with the step.
            pub(crate) fn across(&self, from: &Self, now: &Self) -> Self {
                Options {
                    $($field: pick(&self.$field, &from.$field, &now.$field).clone(),)*
                    flags: std::array::from_fn(|i| *pick(&self.flags[i], &from.flags[i], &now.flags[i])),
                }
            }

            /// Take in what a later tick of the same gesture changed (`before` → `after`), and
            /// nothing changed between ticks by commands outside the gesture.
            pub(crate) fn fold(&mut self, before: &Self, after: &Self) {
                $(if before.$field != after.$field {
                    self.$field.clone_from(&after.$field);
                })*
                for ((on, was), is) in self.flags.iter_mut().zip(before.flags).zip(after.flags) {
                    if was != is {
                        *on = is;
                    }
                }
            }
        }
    };
}

options!(
    loop_record: bool,
    quickpunch: bool,
    pre_post_roll: bool,
    loop_playback: bool,
    link_timeline_edit: bool,
    link_track_edit: bool,
    insertion_follows_playback: bool,
    tab_to_transient: bool,
    mirrored_midi: bool,
    automation_follows_edit: bool,
    markers_follow_edit: bool,
    layered_editing: bool,
    click: bool,
    countoff: bool,
    midi_merge: bool,
    pre_fader_metering: bool,
    delay_compensation: bool,
    record_mode: String,
    scrolling: String,
    solo_mode: String,
    keyboard_focus: String,
    pre_roll: Samples,
    post_roll: Samples,
);
