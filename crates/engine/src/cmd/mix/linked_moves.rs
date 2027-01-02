//! Relative moves of linked mixer controls that run into the end of their range.

use soundcraft_model::TrackId;

/// A control a mix group moves by the same amount on every member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    Volume,
    /// The record level of a record-enabled audio track, apart from its play level.
    RecordVolume,
    Pan(usize),
    SendLevel(usize),
    SendPan(usize),
}

/// The linked controls that stand at the end of their range although the drag going on moved them further, and where they
/// would be. When the drag turns back they wait there for it, so a fader pulled to the bottom and up again leaves the
/// balance of its group as it was. Kept for one drag only (see [`crate::Engine::linked_moves`]).
#[derive(Debug, Default)]
pub(crate) struct LinkedMoves(Vec<(TrackId, Control, f32)>);

impl LinkedMoves {
    /// Drops what is kept for the send of `track` in `slot`: the send there is another one now.
    pub(crate) fn forget_send(&mut self, track: TrackId, slot: usize) {
        self.0.retain(|(t, c, _)| *t != track || !matches!(c, Control::SendLevel(s) | Control::SendPan(s) if *s == slot));
    }

    /// Moves `value`, the `control` of `track`, by `by` within `range`. Returns whether it was held at an end.
    pub(super) fn shift(&mut self, track: TrackId, control: Control, value: &mut f32, by: f32, range: (f32, f32)) -> bool {
        let held = |v: f32| v.clamp(range.0, range.1);
        let past = self.0.iter().position(|(t, c, _)| (*t, *c) == (track, control)).map(|i| self.0.swap_remove(i).2);
        // Set by something else since: from where it is now.
        let to = past.filter(|past| held(*past) == *value).unwrap_or(*value) + by;
        *value = held(to);
        if *value != to {
            self.0.push((track, control, to));
        }
        *value != to
    }
}
