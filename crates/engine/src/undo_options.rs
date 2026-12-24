//! The Options settings an undo step keeps from each of its ends, so Undo and Redo move only the
//! settings the step itself changed.

use soundcraft_model::{AutomationKind, EditState};
use soundcraft_time::Samples;

/// Flags for the `options.*` toggles in `cmd/setup_more.rs`, the Groups list filters and `automation.enable`.
const FLAGS: [&str; 19] = [
    "groups_display_edit",
    "groups_display_mix",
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
    AutomationKind::Volume.off_flag(),
    AutomationKind::Pan.off_flag(),
    AutomationKind::Mute.off_flag(),
    AutomationKind::SendLevel.off_flag(),
    AutomationKind::SendPan.off_flag(),
    AutomationKind::SendMute.off_flag(),
    AutomationKind::Plugin.off_flag(),
];

/// `to` when the step changed the setting (`from` → `to`) and it is still as the step left it,
/// otherwise `now`.
fn pick<'a, T: PartialEq>(to: &'a T, from: &T, now: &'a T) -> &'a T {
    if to != from && now == from { to } else { now }
}

/// A manual change between ticks breaks the chain for this setting. Undo should then
/// return to the manual value, even if the tick brings it back to the original value.
fn fold_change<T: Clone + PartialEq>(start: &mut T, end: &mut T, before: &T, after: &T) {
    if before != after {
        if end != before {
            start.clone_from(before);
        }
        end.clone_from(after);
    }
}

macro_rules! options {
    ($($field:ident: $ty:ty),* $(,)?) => {
        /// The settings for Options, the Groups list and enabled automation parameters.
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

            /// Extend the gesture only for settings this tick changed.
            pub(crate) fn fold(&mut self, start: &mut Self, before: &Self, after: &Self) {
                $(fold_change(&mut start.$field, &mut self.$field, &before.$field, &after.$field);)*
                for (i, end) in self.flags.iter_mut().enumerate() {
                    fold_change(&mut start.flags[i], end, &before.flags[i], &after.flags[i]);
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
