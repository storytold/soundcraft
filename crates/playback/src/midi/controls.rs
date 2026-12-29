//! Routing on the MIDI producer and UI threads. The audio callback only sees performance MIDI.

use super::{LiveMidi, MidiFeed, PoisonError};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// A continuous turn ends when its controls rest this long.
pub const GESTURE_PAUSE: Duration = Duration::from_millis(300);

/// One batch from a single CC, with no [`GESTURE_PAUSE`] inside it. Absolute knobs use the latest value, relative encoders
/// accumulate signed increments, and momentary buttons count rising edges.
#[derive(Clone, Copy)]
pub struct ControlChange {
    pub event: LiveMidi,
    steps: i32,
    range: (i32, i32),
    pub presses: u32,
    /// Whether MIDI Learn was waiting for a control when this was captured.
    learning: bool,
    /// Arrival times of the batch's first message, its last one and the last one that brought a
    /// new value, on [`MidiFeed::clock`].
    since: i64,
    at: i64,
    changed_at: i64,
}

impl ControlChange {
    /// Preserve the effect of hitting either endpoint and then reversing between UI frames.
    pub fn relative_value(&self, position: u8) -> u8 {
        // capture() shifts both endpoints by the same delta and clamps monotonically.
        (i32::from(position) + self.steps).clamp(self.range.0, self.range.1) as u8
    }

    /// Whether this was captured while MIDI Learn waited for a control: a move of an assigned
    /// control captured before Learn started still goes to the mixer.
    pub fn learning(&self) -> bool {
        self.learning
    }

    /// When the batch began, on [`MidiFeed::clock`].
    pub fn since(&self) -> i64 {
        self.since
    }

    /// When the control last moved, on [`MidiFeed::clock`]. Every message of a relative encoder
    /// is a movement; an absolute control that repeats its value has not moved.
    pub fn moved_at(&self, relative: bool) -> i64 {
        if relative { self.at } else { self.changed_at }
    }

    /// Whether `next`, the same CC again, continues this batch without hiding a pause.
    fn continues(&self, next: &Self) -> bool {
        let pause = i64::try_from(GESTURE_PAUSE.as_micros()).unwrap_or(i64::MAX);
        next.at.saturating_sub(self.at) < pause && (next.event.data2 == self.event.data2 || next.at.saturating_sub(self.changed_at) < pause)
    }
}

#[derive(Default)]
pub(super) struct ControlTap {
    sources: BTreeMap<String, BTreeSet<(u8, u8)>>,
    learning: bool,
    candidate: Option<(u8, u8, u8)>,
    first: Option<ControlChange>,
    pending: Vec<ControlChange>,
    held: BTreeSet<(u8, u8, u8)>,
}

impl ControlTap {
    pub(super) fn disconnect(&mut self, port: u8) {
        self.held.retain(|&(p, _, _)| p != port);
        self.pending.retain(|change| change.event.port != port);
        if self.first.is_some_and(|change| change.event.port == port) {
            self.first = None;
        }
        if self.candidate.is_some_and(|(p, _, _)| p == port) {
            self.candidate = None;
        }
    }

    /// None passes through to instruments and recording. A captured event wakes the UI
    /// only on the transition from an empty batch to pending work.
    pub(super) fn capture(&mut self, device: &str, event: LiveMidi, now: i64) -> Option<bool> {
        let channel = (event.status & 15) + 1;
        let source = (event.port, channel, event.data1);
        if !self.sources.get(device).is_some_and(|ccs| ccs.contains(&(channel, event.data1)))
            && (!self.learning || *self.candidate.get_or_insert(source) != source)
        {
            return None;
        }
        let empty = self.first.is_none() && self.pending.is_empty();
        let down = event.data2 >= 64;
        let pressed = if down {
            self.held.insert(source)
        } else {
            self.held.remove(&source);
            false
        };
        let delta = i32::from(event.data2) - 64;
        let mut change = ControlChange {
            event,
            steps: delta,
            range: (delta.max(0), (127 + delta).min(127)),
            presses: u32::from(pressed),
            learning: self.learning,
            since: now,
            at: now,
            changed_at: now,
        };
        if self.learning && empty {
            self.first = Some(change);
        } else {
            // One latest move per source and turn, ordered by its last message. The first learn
            // event is kept separately so a stalled frame can both assign and apply a knob. A move
            // captured before Learn started is not merged into one captured during it, nor is one
            // from before a pause merged into one from after it.
            if let Some(i) = self
                .pending
                .iter()
                .rposition(|c| (c.event.port, c.event.status, c.event.data1, c.learning) == (event.port, event.status, event.data1, self.learning))
                && self.pending.get(i).is_some_and(|old| old.continues(&change))
            {
                let old = self.pending.remove(i);
                change.since = old.since;
                if change.event.data2 == old.event.data2 {
                    change.changed_at = old.changed_at;
                }
                change.range = ((old.range.0 + delta).clamp(0, 127), (old.range.1 + delta).clamp(0, 127));
                change.steps = (old.steps + delta).clamp(-127, 127);
                change.presses = old.presses.saturating_add(change.presses);
            }
            self.pending.push(change);
        }
        Some(empty)
    }
}

impl MidiFeed {
    /// Publish all valid project assignments by device name. A newly arriving port uses
    /// this table on its first message, without waiting for the next UI rescan.
    pub fn set_control_sources(&self, sources: impl IntoIterator<Item = (String, u8, u8)>, learning: bool) {
        let mut table = BTreeMap::<_, BTreeSet<_>>::new();
        for (device, channel, cc) in sources {
            table.entry(device).or_default().insert((channel, cc));
        }
        let mut tap = self.controls.lock().unwrap_or_else(PoisonError::into_inner);
        // Reserve on the UI thread for each mapped source and one learn candidate.
        let capacity = table.values().map(BTreeSet::len).sum::<usize>() + 1;
        let extra = capacity.saturating_sub(tap.pending.len());
        tap.pending.reserve(extra);
        let candidate = tap.candidate;
        tap.held.retain(|&(port, ch, cc)| {
            (learning && candidate == Some((port, ch, cc)))
                || self.ports().name(port).is_some_and(|name| table.get(name).is_some_and(|keys| keys.contains(&(ch, cc))))
        });
        tap.sources = table;
        tap.learning = learning;
        if !learning {
            tap.candidate = None;
        }
    }

    /// A new learn or document starts with fresh input.
    pub fn clear_control_capture(&self) {
        let mut tap = self.controls.lock().unwrap_or_else(PoisonError::into_inner);
        tap.held.clear();
        tap.first = None;
        tap.pending.clear();
        tap.candidate = None;
        tap.learning = false;
    }

    pub fn set_control_wake(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.control_wake.get_or_init(|| Box::new(wake));
    }

    /// Whether a change still waiting for the UI began before `micros`, on [`Self::clock`].
    pub fn control_queued_before(&self, micros: i64) -> bool {
        let tap = self.controls.lock().unwrap_or_else(PoisonError::into_inner);
        tap.first.iter().chain(&tap.pending).any(|change| change.since < micros)
    }

    pub fn control_changes(&self) -> impl Iterator<Item = ControlChange> + use<> {
        let mut tap = self.controls.lock().unwrap_or_else(PoisonError::into_inner);
        let first = tap.first.take();
        let changes: Vec<_> = first.into_iter().chain(tap.pending.drain(..)).collect();
        changes.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn midi_learn_relative_turn_keeps_endpoint_reversal_and_unplug_releases_buttons() {
        let feed = MidiFeed::default();
        let port = feed.ports().assign("Controller");
        feed.set_control_sources([("Controller".into(), 1, 22), ("Controller".into(), 1, 112)], false);
        feed.receive(port, &[0xb0, 112, 68]);
        feed.receive(port, &[0xb0, 112, 62]);
        let turn = feed.control_changes().next().unwrap();
        assert_eq!(turn.relative_value(126), 125);
        assert_eq!(turn.relative_value(64), 66);
        feed.receive(port, &[0xb0, 22, 127]);
        let open = std::sync::atomic::AtomicBool::new(true);
        feed.close_port(&open, port);
        assert!(feed.control_changes().next().is_none());
        feed.receive(port, &[0xb0, 22, 127]);
        assert_eq!(feed.control_changes().next().unwrap().presses, 1);
    }

    #[test]
    fn midi_learn_wakes_once_per_batch_and_keeps_the_final_value() {
        let feed = MidiFeed::default();
        let port = feed.ports().assign("Keys");
        let wakes = Arc::new(AtomicUsize::default());
        let count = Arc::clone(&wakes);
        feed.set_control_wake(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        feed.set_control_sources([("Keys".into(), 1, 71)], true);
        feed.receive(port, &[0xb0, 99, 0]); // NRPN must reach the instrument intact.
        feed.receive(port, &[0xb0, 21, 2]); // First unassigned control starts learning.
        feed.receive(port, &[0xb0, 22, 3]); // Another unassigned control still plays through.
        for v in 0..500 {
            feed.receive(port, &[0xb0, 21, (v % 128) as u8]);
        }
        feed.receive(port, &[0xb0, 71, 75]);
        feed.receive(port, &[0xb0, 21, 99]);
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(feed.control_changes().map(|e| (e.event.data1, e.event.data2)).collect::<Vec<_>>(), [(21, 2), (71, 75), (21, 99)]);
        assert_eq!(std::iter::from_fn(|| feed.next()).map(|(_, e)| e.data1).collect::<Vec<_>>(), [99, 22]);
        feed.receive(port, &[0xb0, 71, 20]);
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn a_pause_keeps_queued_values_of_one_control_apart() {
        let feed = MidiFeed::default();
        let port = feed.ports().assign("Keys");
        feed.set_control_sources([("Keys".into(), 1, 71)], false);
        let send = |at, value| {
            feed.set_clock(at);
            feed.receive(port, &[0xb0, 71, value]);
        };
        let batches = || feed.control_changes().map(|c| (c.event.data2, c.since(), c.moved_at(false), c.moved_at(true))).collect::<Vec<_>>();
        send(0, 10);
        send(299_999, 11);
        send(599_999, 12); // Exactly the pause after the last message.
        assert_eq!(batches(), [(11, 0, 299_999, 299_999), (12, 599_999, 599_999, 599_999)]);
        send(1_000_000, 20);
        send(1_200_000, 20); // A repeated value is no movement of an absolute control.
        assert!(feed.control_queued_before(1_000_001));
        assert!(!feed.control_queued_before(1_000_000));
        send(1_400_000, 21);
        assert_eq!(batches(), [(20, 1_000_000, 1_000_000, 1_200_000), (21, 1_400_000, 1_400_000, 1_400_000)]);
        assert!(!feed.control_queued_before(i64::MAX), "nothing is queued");
    }

    #[test]
    fn switch_pedal_release_reaches_performance_during_learn() {
        let feed = MidiFeed::default();
        let port = feed.ports().assign("Keys");
        for cc in 64..=69 {
            feed.set_control_sources([], false);
            feed.receive(port, &[0xb0, cc, 127]);
            feed.set_control_sources([], true);
            feed.receive(port, &[0xb0, cc, 0]);
            let performance: Vec<_> = std::iter::from_fn(|| feed.next()).map(|(_, e)| (e.data1, e.data2)).collect();
            assert_eq!(performance, [(cc, 127), (cc, 0)]);
            assert!(feed.control_changes().next().is_none());
        }
    }
}
