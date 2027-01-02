//! The Options settings, the settings of the Setup menu, and the tracks' MIDI settings
//! an undo step keeps from each of its ends, so Undo and Redo move only the settings the step itself
//! changed.

use soundcraft_model::{AutomationKind, EditState, Session, TrackId};
use soundcraft_time::Samples;
use std::collections::{BTreeMap, BTreeSet};

/// The flags of the `options.*` toggles in `cmd/setup_more.rs`, Wait for Note (`cmd/options.rs`),
/// the Groups list filters, and `automation.enable`.
const FLAGS: [&str; 20] = [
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
    crate::cmd::WAIT_FOR_NOTE,
    AutomationKind::Volume.off_flag(),
    AutomationKind::Pan.off_flag(),
    AutomationKind::Mute.off_flag(),
    AutomationKind::SendLevel.off_flag(),
    AutomationKind::SendPan.off_flag(),
    AutomationKind::SendMute.off_flag(),
    AutomationKind::Plugin.off_flag(),
];

/// The `values` of the AFL and PFL listen levels: monitoring levels, kept as the Options are.
const LEVELS: [&str; 2] = [soundcraft_mix::AFL_LEVEL_KEY, soundcraft_mix::PFL_LEVEL_KEY];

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

/// Names of tracks' MIDI settings, as in the edit values.
pub(crate) type MidiNames = BTreeSet<String>;

/// The global MIDI playback offset, and the MIDI Track Offset (`midi.offset.<track>`) and MIDI Real-Time Properties (`rtp.<track>.<name>`)
/// of every track, by their names in the edit values. One that plays the same as none is left out, so
/// storing it or taking it off is not a change.
#[derive(Debug, Clone, PartialEq)]
struct TrackMidi(BTreeMap<String, f64>);

impl TrackMidi {
    const PREFIXES: [&str; 2] = ["midi.offset.", "rtp."];

    fn of(ed: &EditState) -> Self {
        let named = |prefix: &'static str| ed.values.range(prefix.to_string()..).take_while(move |(name, _)| name.starts_with(prefix));
        let set = Self::PREFIXES.into_iter().flat_map(named).filter(|(name, v)| !Self::is_neutral(name, **v));
        TrackMidi(set.map(|(name, v)| (name.clone(), *v)).collect())
    }

    /// Whether playback, and writing into the notes, treat `v` as no value: a duration of 100 %, or
    /// else less than one step from 0, as the fraction is cut off.
    fn is_neutral(name: &str, v: f64) -> bool {
        if name.starts_with("rtp.") && name.ends_with(".duration") { v == 100.0 } else { v.trunc() == 0.0 }
    }

    fn apply(&self, ed: &mut EditState) {
        ed.values.retain(|name, _| !Self::PREFIXES.iter().any(|prefix| name.starts_with(prefix)));
        ed.values.extend(self.0.iter().map(|(name, v)| (name.clone(), *v)));
    }

    fn track(name: &str) -> Option<TrackId> {
        let id = Self::PREFIXES.iter().find_map(|prefix| name.strip_prefix(prefix))?;
        id.split('.').next()?.parse().ok().map(TrackId)
    }

    /// As [`Options::across`], but what the step changed always moves with it, also when it was set
    /// since: the step wrote the properties into the notes, so with both the track would play them
    /// twice. What it changed is added to `moved`, which knows it from then on. A track that is not
    /// in both `left`, the session the step leaves, and `doc`, the one it restores, gets what `doc`
    /// holds for it: Undo frees the track's number for a new track, which must not take over these
    /// settings, and a track that comes back has its own. The global offset (`midi.offset.global`) belongs to no track.
    fn across(&self, from: &Self, now: &Self, moved: &mut MidiNames, left: &Session, doc: &Session) -> Self {
        moved.extend(self.0.keys().chain(from.0.keys()).filter(|name| self.0.get(*name) != from.0.get(*name)).cloned());
        let held = Self::of(&doc.edit);
        let names: BTreeSet<&String> = [self, from, now, &held].into_iter().flat_map(|m| m.0.keys()).collect();
        let value = |name: &String| {
            if Self::track(name).is_none_or(|t| left.track(t).is_some() && doc.track(t).is_some()) {
                if moved.contains(name) { self.0.get(name) } else { now.0.get(name) }
            } else {
                held.0.get(name)
            }
        };
        TrackMidi(names.into_iter().filter_map(|name| Some((name.clone(), *value(name)?))).collect())
    }
}

/// As [`fold_change`], for each setting by its key.
fn fold_changes<K: Clone + Ord, T: Clone + PartialEq>(
    start: &mut BTreeMap<K, T>,
    end: &mut BTreeMap<K, T>,
    before: &BTreeMap<K, T>,
    after: &BTreeMap<K, T>,
) {
    if before == after {
        return;
    }
    let keys: BTreeSet<&K> = before.keys().chain(after.keys()).collect();
    for key in keys {
        let (mut first, mut last) = (start.get(key).cloned(), end.get(key).cloned());
        fold_change(&mut first, &mut last, &before.get(key).cloned(), &after.get(key).cloned());
        for (map, v) in [(&mut *start, first), (&mut *end, last)] {
            match v {
                Some(v) => map.insert(key.clone(), v),
                None => map.remove(key),
            };
        }
    }
}

/// A setting kept by name: a flag that is on, a text (kept as the flag `name=text`) or a number.
#[derive(Debug, Clone, PartialEq)]
enum Named {
    On,
    Text(String),
    Number(f64),
}

/// Which of the [`Named`] settings one is. A name can hold one of each at once (`setup.peripherals`
/// stores them apart), so each is a setting of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    On,
    Text,
    Number,
}

/// The session's MIDI Input Quantize, Input Filter, Input Devices, Beat Clock and MIDI Studio
/// settings, its click sound, Video Track Online, its video, timecode and feet+frames positions,
/// and its hardware, disk, peripherals and transcription settings (`setup.*`, `video.online` and
/// `event.input_quantize`), by their names in the edit flags and values and their [`Kind`].
#[derive(Debug, Clone, PartialEq)]
struct Setup(BTreeMap<(String, Kind), Named>);

impl Setup {
    const PREFIXES: [&str; 14] = [
        "click.",
        "disk.",
        "engine.",
        soundcraft_model::FEET_FRAMES_START,
        "midi.beat_clock",
        "midi.filter.",
        "midi.input.",
        "midi.input_quantize",
        "midi.studio.",
        "peripherals.",
        "sync.external_offset",
        "transcription.",
        "video.offline",
        "video.sync_offset",
    ];

    fn holds(name: &str) -> bool {
        Self::PREFIXES.iter().any(|prefix| name.starts_with(prefix))
    }

    fn of(ed: &EditState) -> Self {
        let flags = ed.flags.iter().filter(|f| Self::holds(f)).map(|f| match f.split_once('=') {
            Some((name, text)) => ((name.to_string(), Kind::Text), Named::Text(text.to_string())),
            None => ((f.clone(), Kind::On), Named::On),
        });
        let values = ed.values.iter().filter(|(name, _)| Self::holds(name)).map(|(name, v)| ((name.clone(), Kind::Number), Named::Number(*v)));
        Setup(flags.chain(values).collect())
    }

    fn apply(&self, ed: &mut EditState) {
        ed.flags.retain(|f| !Self::holds(f));
        ed.values.retain(|name, _| !Self::holds(name));
        for ((name, _), v) in &self.0 {
            match v {
                Named::On => drop(ed.flags.insert(name.clone())),
                Named::Text(text) => drop(ed.flags.insert(format!("{name}={text}"))),
                Named::Number(v) => drop(ed.values.insert(name.clone(), *v)),
            }
        }
    }

    /// The track whose record folder `name` holds.
    fn track(name: &str) -> Option<TrackId> {
        name.strip_prefix("disk.track.")?.parse().ok().map(TrackId)
    }

    /// As [`Options::across`], but a track that is not in both `left` and `doc` gets the record folder
    /// `doc` holds for it, as [`TrackMidi::across`] does.
    fn across(&self, from: &Self, now: &Self, left: &Session, doc: &Session) -> Self {
        let held = Self::of(&doc.edit);
        let keys: BTreeSet<&(String, Kind)> = [self, from, now, &held].into_iter().flat_map(|m| m.0.keys()).collect();
        let value = |key: &(String, Kind)| {
            if Self::track(&key.0).is_none_or(|t| left.track(t).is_some() && doc.track(t).is_some()) {
                pick(&self.0.get(key), &from.0.get(key), &now.0.get(key)).cloned()
            } else {
                held.0.get(key).cloned()
            }
        };
        Setup(keys.into_iter().filter_map(|key| Some((key.clone(), value(key)?))).collect())
    }
}

macro_rules! options {
    ($($field:ident: $ty:ty),* $(,)?) => {
        /// The settings for Options, Setup, the Groups list and enabled automation parameters, and the tracks' MIDI settings.
        #[derive(Debug, Clone, PartialEq)]
        pub(crate) struct Options {
            $($field: $ty,)*
            flags: [bool; FLAGS.len()],
            levels: [Option<f64>; LEVELS.len()],
            setup: Setup,
            track_midi: TrackMidi,
        }

        impl Options {
            pub(crate) fn of(ed: &EditState) -> Self {
                Options {
                    $($field: ed.$field.clone(),)*
                    flags: FLAGS.map(|f| ed.flag(f)),
                    levels: LEVELS.map(|k| ed.values.get(k).copied()),
                    setup: Setup::of(ed),
                    track_midi: TrackMidi::of(ed),
                }
            }

            pub(crate) fn apply(&self, ed: &mut EditState) {
                $(ed.$field.clone_from(&self.$field);)*
                for (f, on) in FLAGS.iter().zip(self.flags) {
                    ed.set_flag(f, on);
                }
                for (k, v) in LEVELS.iter().zip(self.levels) {
                    match v {
                        Some(v) => ed.values.insert((*k).to_string(), v),
                        None => ed.values.remove(*k),
                    };
                }
                self.setup.apply(ed);
                self.track_midi.apply(ed);
            }

            /// The settings after Undo or Redo of a step from `from` to `self`: each as it is
            /// `now`, except one the step changed that is still as the step left it, which moves
            /// with the step. The tracks' MIDI settings go by [`TrackMidi::across`] instead. The step
            /// leaves the session `left` and restores `doc`.
            pub(crate) fn across(&self, from: &Self, now: &Self, midi_moved: &mut MidiNames, left: &Session, doc: &Session) -> Self {
                Options {
                    $($field: pick(&self.$field, &from.$field, &now.$field).clone(),)*
                    flags: std::array::from_fn(|i| *pick(&self.flags[i], &from.flags[i], &now.flags[i])),
                    levels: std::array::from_fn(|i| *pick(&self.levels[i], &from.levels[i], &now.levels[i])),
                    setup: self.setup.across(&from.setup, &now.setup, left, doc),
                    track_midi: self.track_midi.across(&from.track_midi, &now.track_midi, midi_moved, left, doc),
                }
            }

            /// Extend the gesture only for settings this tick changed.
            pub(crate) fn fold(&mut self, start: &mut Self, before: &Self, after: &Self) {
                $(fold_change(&mut start.$field, &mut self.$field, &before.$field, &after.$field);)*
                for (i, end) in self.flags.iter_mut().enumerate() {
                    fold_change(&mut start.flags[i], end, &before.flags[i], &after.flags[i]);
                }
                for (i, end) in self.levels.iter_mut().enumerate() {
                    fold_change(&mut start.levels[i], end, &before.levels[i], &after.levels[i]);
                }
                fold_changes(&mut start.setup.0, &mut self.setup.0, &before.setup.0, &after.setup.0);
                fold_changes(&mut start.track_midi.0, &mut self.track_midi.0, &before.track_midi.0, &after.track_midi.0);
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
    countoff_bars: u32,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn midi(offset: Option<f64>) -> TrackMidi {
        TrackMidi(offset.map(|v| ("midi.offset.1".to_string(), v)).into_iter().collect())
    }

    #[test]
    fn a_gesture_spans_the_midi_settings_its_ticks_changed() {
        // The first tick sets the offset, the second takes it off again.
        let (mut start, mut end) = (midi(None), midi(Some(1.0)));
        fold_changes(&mut start.0, &mut end.0, &midi(Some(1.0)).0, &midi(None).0);
        assert_eq!((start, end), (midi(None), midi(None)));

        // An offset set by hand between the ticks is where the change starts.
        let (mut start, mut end) = (midi(None), midi(Some(1.0)));
        fold_changes(&mut start.0, &mut end.0, &midi(Some(5.0)).0, &midi(Some(2.0)).0);
        assert_eq!((start, end), (midi(Some(5.0)), midi(Some(2.0))));
    }
}
