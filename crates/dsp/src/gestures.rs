//! Which parameters a person is holding in a plugin's own editor.
//!
//! Automation is written from these, never from bare value changes: a plugin also reports values
//! nobody turned (its own modulation, a preset it loaded, a value the host just gave it), and
//! those must not end up in a lane.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// A parameter someone moved in the plugin's own editor (see [`crate::PluginEditor::gestures`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ParamGesture {
    /// The parameter, as in [`crate::PluginInfo::params`].
    pub id: String,
    /// The last value the gesture gave it, in SoundCraft units.
    pub value: f32,
    /// What the parameter was before the gesture, if the host knows.
    pub before: Option<f32>,
    /// Still held. False when it was let go since the last call. One let go and grabbed again since
    /// then is two gestures, in that order.
    pub held: bool,
}

/// A gesture in the plugin's own numbers (see [`GestureTracker::take`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawGesture {
    pub id: u32,
    pub value: f64,
    pub before: Option<f64>,
    pub held: bool,
}

#[derive(Debug, Clone, Copy)]
struct Open {
    id: u32,
    before: Option<f64>,
    /// The last value set while held (`None`: grabbed, not moved yet).
    value: Option<f64>,
    held: bool,
    /// Taken hold of with the mouse, or moved: someone's hand is on it.
    hand: bool,
    /// Taken hold of with the mouse.
    pressed: bool,
    /// Grabbed since the last [`GestureTracker::take`].
    fresh: bool,
    /// Not to be recorded, whatever happens to it until it is let go (see [`GestureTracker::begin_aside`]).
    aside: bool,
}

/// Follows a plugin's begin, change and end calls for the plugin hosts, by the format's own
/// numeric ids and values.
///
/// A change outside a gesture is not kept. Nor is a gesture that leaves its parameter where it was
/// without a mouse button down as it began: some plugins grab a control and set it to the value it
/// has, by themselves, as playback starts. Several parameters grabbed, set and let go between two
/// calls of [`Self::take`] are not one either: a hand moves one control in so short a time, a
/// plugin loading a preset sets many.
#[derive(Debug, Default)]
pub struct GestureTracker {
    open: Vec<Open>,
    /// Let go and grabbed again since the last [`Self::take`]: at most one for each in `open`.
    released: Vec<Open>,
    /// The last value known of each parameter given to [`Self::know`].
    known: HashMap<u32, f64>,
    /// How many more [`Self::take`] calls follow a [`Self::values_replaced`].
    replaced: u8,
    /// Nothing that begins before this is a hand (see [`Self::opened`]).
    opening_until: Option<Instant>,
}

impl GestureTracker {
    /// Most parameters followed at once; further ones are not recorded.
    const MAX: usize = 256;
    /// The part of a parameter's range within which a value counts as the one it had, as plugins
    /// round what they report. Small, for a range of frequencies has much going on at its low end.
    const STILL: f64 = 0.000_1;
    /// How long a window takes to settle after it opened: far less than a person needs to find a
    /// control in it and grab it.
    pub const OPENING: Duration = Duration::from_millis(500);

    /// The value a parameter has now, for a later gesture's `before`: every parameter's when the
    /// editor opens, and one the host sets afterwards.
    pub fn know(&mut self, id: u32, value: f64) {
        self.known.insert(id, value);
    }

    /// The editor's window has just opened. Some plugins set a control up with a whole gesture then,
    /// and may never end it: what began on the way, or begins within [`Self::OPENING`], is not a hand.
    pub fn opened(&mut self) {
        self.open.clear();
        self.released.clear();
        self.opening_until = Instant::now().checked_add(Self::OPENING);
    }

    /// A control is grabbed; `pressed`: with a mouse button down. One that isn't, as from a screen
    /// reader or a control surface, counts once it moves.
    pub fn begin(&mut self, id: u32, pressed: bool) {
        self.grab(id, pressed, false);
    }

    /// A control is grabbed that the host is not to record: the plugin marked it so, or it was grabbed while the
    /// window opened, which the host knew when it happened. Its values, up to the release, move nothing in a lane.
    /// One already held by a hand stays a hand's.
    pub fn begin_aside(&mut self, id: u32) {
        self.grab(id, false, true);
    }

    fn grab(&mut self, id: u32, pressed: bool, aside: bool) {
        if self.opening_until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        self.opening_until = None;
        let grabbed = Open { id, before: self.known.get(&id).copied(), value: None, held: true, hand: pressed, pressed, fresh: true, aside };
        let room = self.open.len() < Self::MAX;
        match self.open.iter_mut().find(|g| g.id == id) {
            Some(g) if g.held && aside => {}
            Some(g) if g.held => (g.hand, g.pressed, g.aside) = (g.hand || pressed, pressed, false),
            Some(g) => {
                let last = std::mem::replace(g, grabbed);
                // Clicked more than once between two calls: one gesture, up to the last release.
                match self.released.iter_mut().find(|r| r.id == id) {
                    Some(r) => (r.value, r.hand) = (last.value.or(r.value), r.hand || last.hand),
                    None => self.released.push(last),
                }
            }
            None if room => self.open.push(grabbed),
            None => {}
        }
    }

    pub fn change(&mut self, id: u32, value: f64) {
        if !value.is_finite() {
            return;
        }
        if let Some(known) = self.known.get_mut(&id) {
            *known = value;
        }
        if let Some(g) = self.open.iter_mut().find(|g| g.id == id && g.held && !g.aside) {
            g.value = Some(value);
        }
    }

    /// A value the plugin marked not to be recorded: known from now on, but no gesture takes it.
    pub fn change_unrecorded(&mut self, id: u32, value: f64) {
        if let (true, Some(known)) = (value.is_finite(), self.known.get_mut(&id)) {
            *known = value;
        }
    }

    pub fn end(&mut self, id: u32) {
        if let Some(g) = self.open.iter_mut().find(|g| g.id == id) {
            g.held = false;
        }
    }

    /// The plugin said it replaced its values itself (a preset): what began since the last
    /// [`Self::take`] was not a hand. Nor is what begins before the next one: the values may come
    /// from the audio thread, a little after the word. A single control the mouse is still on stays a
    /// hand: some plugins say so whenever one control moves others.
    pub fn values_replaced(&mut self) {
        self.replaced = 2;
    }

    /// Whether the values given to [`Self::know`] are out of date.
    pub fn is_stale(&self) -> bool {
        self.replaced > 0
    }

    /// Forgets every gesture (the editor closed: nothing in it can be held any more).
    pub fn clear(&mut self) {
        self.open.clear();
        self.released.clear();
        self.known.clear();
        self.replaced = 0;
        self.opening_until = None;
    }

    /// The gestures that moved a parameter. One let go is returned once; one still held is
    /// returned by every call, after the one of the same parameter let go before it. `span` tells a parameter's range, from its lowest value to its
    /// highest.
    pub fn take(&mut self, span: impl Fn(u32) -> f64) -> Vec<RawGesture> {
        let mut all = std::mem::take(&mut self.released);
        all.append(&mut self.open);
        for g in &mut all {
            let moved = |(value, before): (f64, f64)| (value - before).abs() > span(g.id) * Self::STILL;
            // One whose earlier value isn't known may well have moved.
            g.hand |= g.value.is_some_and(|value| g.before.is_none_or(|before| moved((value, before))));
        }
        if self.replaced > 0 {
            self.replaced -= 1;
            let one = parameters(&all, |g| g.fresh && !g.aside) == 1;
            all.retain(|g| !g.fresh || (one && g.held && g.pressed));
        }
        let instant = |g: &Open| g.fresh && !g.held && g.value.is_some();
        if parameters(&all, instant) > 1 {
            all.retain(|g| !instant(g));
        }
        let out =
            all.iter().filter(|g| g.hand).filter_map(|g| Some(RawGesture { id: g.id, value: g.value?, before: g.before, held: g.held })).collect();
        all.retain(|g| g.held);
        for g in &mut all {
            g.fresh = false;
        }
        self.open = all;
        out
    }
}

/// How many different parameters the gestures that `which` picks are of.
fn parameters(all: &[Open], which: impl Fn(&Open) -> bool) -> usize {
    all.iter().filter(|g| which(g)).map(|g| g.id).collect::<HashSet<_>>().len()
}

#[cfg(test)]
mod tests {
    use super::{GestureTracker, RawGesture};

    fn raw(id: u32, value: f64, before: Option<f64>, held: bool) -> RawGesture {
        RawGesture { id, value, before, held }
    }

    #[test]
    fn only_a_held_control_is_a_gesture() {
        let mut t = GestureTracker::default();
        // The plugin's own modulation moves a parameter nobody holds.
        t.change(1, 0.3);
        assert!(t.take(|_| 1.0).is_empty());
        // Grabbed but not moved: nothing to write yet.
        t.know(2, 0.1);
        t.begin(2, true);
        assert!(t.take(|_| 1.0).is_empty());
        t.change(2, 0.4);
        t.change(1, 0.9);
        assert_eq!(t.take(|_| 1.0), vec![raw(2, 0.4, Some(0.1), true)]);
        assert_eq!(t.take(|_| 1.0), vec![raw(2, 0.4, Some(0.1), true)], "still held, though it did not move");
        t.end(2);
        t.change(2, 0.8);
        assert_eq!(t.take(|_| 1.0), vec![raw(2, 0.4, Some(0.1), false)], "a change after the release is not the hand's");
        assert!(t.take(|_| 1.0).is_empty());
        t.begin(2, true);
        t.change(2, 0.5);
        assert_eq!(t.take(|_| 1.0), vec![raw(2, 0.5, Some(0.8), true)], "grabbed again: before it is what the plugin had by then");
    }

    /// A window that opens can grab a control, set it to where it stands or close to it, and let go
    /// or not. A person who then grabs it writes, and holding it still counts.
    #[test]
    fn what_a_window_does_while_it_opens_is_not_a_hand() {
        let mut t = GestureTracker::default();
        t.know(1, 0.5);
        t.begin(1, true);
        t.change(1, 0.5);
        t.opened();
        t.begin(2, true);
        for id in [1, 2] {
            t.change(id, 0.501);
        }
        assert!(t.take(|_| 1.0).is_empty(), "grabbed on the way and just after, neither let go");
        std::thread::sleep(GestureTracker::OPENING);
        t.change(2, 0.6);
        assert!(t.take(|_| 1.0).is_empty(), "still nobody's");
        t.begin(1, true);
        t.change(1, 0.501);
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.501, Some(0.501), true)], "a hand that holds it still");
    }

    /// A plugin that sets a control to the value it has, or nearly, as playback starts: nobody's.
    /// Held on, it is someone's from where it moves; let go without moving, it never was.
    #[test]
    fn a_control_that_stays_where_it_is_needs_the_mouse_on_it() {
        let mut t = GestureTracker::default();
        t.know(1, 50.0);
        let take = |t: &mut GestureTracker| t.take(|_| 100.0);
        t.begin(1, false);
        t.change(1, 50.004);
        assert!(take(&mut t).is_empty(), "rounded");
        t.end(1);
        assert!(take(&mut t).is_empty());
        t.begin(1, false);
        t.change(1, 51.0);
        assert_eq!(take(&mut t), vec![raw(1, 51.0, Some(50.004), true)], "moved without a mouse, as by a screen reader");
        t.change(1, 50.004);
        assert_eq!(take(&mut t), vec![raw(1, 50.004, Some(50.004), true)], "and back: still held");
        t.end(1);
        assert_eq!(take(&mut t).len(), 1);
        t.begin(1, true);
        t.change(1, 50.004);
        assert_eq!(take(&mut t), vec![raw(1, 50.004, Some(50.004), true)], "a hand holding it still");
    }

    #[test]
    fn a_click_is_a_gesture_and_a_loaded_preset_is_not() {
        let mut t = GestureTracker::default();
        let click = |t: &mut GestureTracker, id: u32| {
            t.begin(id, true);
            t.change(id, 1.0);
            t.end(id);
        };
        click(&mut t, 7);
        assert_eq!(t.take(|_| 1.0), vec![raw(7, 1.0, None, false)]);
        // A preset sets many at once, while another control is held.
        t.begin(9, true);
        t.change(9, 0.5);
        let _ = t.take(|_| 1.0);
        click(&mut t, 1);
        click(&mut t, 2);
        assert_eq!(t.take(|_| 1.0), vec![raw(9, 0.5, None, true)]);
        // One that changes a single parameter says so, maybe a poll before the value comes.
        t.values_replaced();
        assert_eq!(t.take(|_| 1.0), vec![raw(9, 0.5, None, true)]);
        click(&mut t, 1);
        assert_eq!(t.take(|_| 1.0), vec![raw(9, 0.5, None, true)]);
        click(&mut t, 1);
        assert_eq!(t.take(|_| 1.0).len(), 2, "a click after that is a hand again");
        t.clear();
        assert!(t.take(|_| 1.0).is_empty());
    }

    /// Some plugins say their values changed whenever one control moves others.
    #[test]
    fn the_one_control_the_mouse_is_on_is_a_hand_also_when_it_changes_others() {
        let mut t = GestureTracker::default();
        t.begin(1, true);
        t.change(1, 0.5);
        t.values_replaced();
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.5, None, true)]);
        t.clear();
        // A preset caught in the middle, clicked on in the plugin's window.
        for id in [1, 2] {
            t.begin(id, true);
            t.change(id, 0.5);
        }
        t.values_replaced();
        assert!(t.take(|_| 1.0).is_empty());
    }

    /// A grab the host was told not to record stays unrecorded until it is let go, and its release leaves nothing held.
    #[test]
    fn a_grab_aside_records_nothing_until_it_is_let_go() {
        let mut t = GestureTracker::default();
        t.know(1, 0.1);
        t.begin_aside(1);
        t.change(1, 0.5);
        t.change_unrecorded(1, 0.6);
        assert!(t.take(|_| 1.0).is_empty());
        t.end(1);
        t.change(1, 0.7);
        assert!(t.take(|_| 1.0).is_empty());
        assert!(t.take(|_| 1.0).is_empty(), "not held any more");
        // What the plugin did meanwhile is what the next gesture starts from.
        t.begin(1, true);
        t.change(1, 0.9);
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.9, Some(0.7), true)]);
    }

    #[test]
    fn a_hand_on_a_control_held_aside_makes_it_a_hand_again() {
        let mut t = GestureTracker::default();
        t.begin_aside(1);
        t.begin(1, true);
        t.change(1, 0.5);
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.5, None, true)]);
        // And a plugin's grab aside does not take a hand's control from it.
        t.begin_aside(1);
        t.change(1, 0.6);
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.6, None, true)]);
    }

    #[test]
    fn a_value_not_to_be_recorded_leaves_a_held_controls_gesture_as_it_was() {
        let mut t = GestureTracker::default();
        t.know(1, 0.1);
        t.begin(1, true);
        t.change(1, 0.5);
        t.change_unrecorded(1, 0.9);
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.5, Some(0.1), true)]);
    }

    #[test]
    fn a_control_let_go_and_grabbed_again_between_two_calls_is_two_gestures() {
        let mut t = GestureTracker::default();
        t.know(1, 0.1);
        t.begin(1, true);
        t.change(1, 0.5);
        t.take(|_| 1.0);
        // The hand's last move comes after that call, and the plugin moves it once it is let go.
        t.change(1, 0.6);
        t.end(1);
        t.change(1, 0.9);
        t.begin(1, true);
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.6, Some(0.1), false)], "grabbed again, not moved yet");
        assert!(t.take(|_| 1.0).is_empty());
        t.end(1);
        t.begin(1, true);
        t.change(1, 0.7);
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.7, Some(0.9), true)]);
        for value in [0.2, 0.3, 0.4] {
            t.end(1);
            t.begin(1, true);
            t.change(1, value);
        }
        assert_eq!(t.take(|_| 1.0), vec![raw(1, 0.3, Some(0.9), false), raw(1, 0.4, Some(0.3), true)], "one control, however often clicked");
    }
}
