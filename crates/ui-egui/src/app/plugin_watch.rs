//! Notices settings changed in a plugin's own window that the plugin says nothing about (a preset
//! picked there, say): its state is compared now and then while the window is open. Another change
//! would be autosaved within a second; this one the plugin keeps to itself.
use super::SoundApp;
use soundcraft_model::{Insert, TrackId};
use soundcraft_playback::PluginStates;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hasher};
use std::time::Duration;
use web_time::Instant;

/// How often a plugin with an open window is compared.
const EVERY: Duration = Duration::from_secs(5);
/// How soon a state that differs is read again: only one that stays counts.
const AGAIN: Duration = Duration::from_secs(1);
/// A plugin whose state takes long to read is read less often: at most this share of the time.
const SHARE: u32 = 200;
/// While recording, a plugin whose state took longer than this to read is left alone until Stop.
const QUICK: Duration = Duration::from_millis(5);

/// A plugin being compared, by its slot (see [`SoundApp::watch_plugin_windows`]).
pub(crate) struct Watched {
    /// The instance compared: another one starts over.
    generation: Option<u64>,
    /// The state it had last (hashed), `None` until its window has been open for a moment: some
    /// plugins change their own state when it opens, which is no edit. A preset picked before that
    /// can't be told from it, and reaches the session with the next read of all plugins.
    known: Option<u64>,
    /// A state that differed when it was last read.
    differs: Option<u64>,
    /// The state stored last, when it was changed in the plugin's window.
    picked: Option<u64>,
    /// What the session sets on it.
    given: BTreeMap<String, f32>,
    cost: Duration,
    next: Instant,
    /// Its window closed: looked at once more, then only when an edit takes `picked` out of the session.
    closed: bool,
    /// The session's revision when that was last checked, once the look after closing is done.
    rested: Option<u64>,
}

impl Watched {
    /// Notes how long a read took. One that was refused can be quick for a slow plugin, and doesn't make it a quick one.
    fn took(&mut self, time: Duration, answered: bool) {
        self.cost = if answered { time } else { self.cost.max(time) };
    }
}

fn hashed(state: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(state);
    h.finish()
}

impl SoundApp {
    /// Stores the state of a plugin that changed in its own window without saying so, which modifies
    /// the session: it is autosaved, also during a take, and asks to be saved.
    ///
    /// Only plugins whose window is open, or closed since the last look, are read (and one an Undo
    /// may have taken a picked state from, see [`Self::keep_picked`]): nothing else
    /// changes them unheard, and an unloaded or untouched one costs nothing. A state counts once it
    /// reads the same twice, so one that never holds still (it follows the sound, or holds the time)
    /// doesn't modify the session over and over.
    pub(crate) fn watch_plugin_windows(&mut self) {
        let Some(p) = &self.player else { return self.watched_plugins.clear() };
        let now = self.clock_now();
        let open = p.open_editors();
        for &key in &open {
            let generation = p.state_generation(key.0, key.1);
            let w = self.watched_plugins.entry(key).or_insert_with(|| Watched {
                generation,
                known: None,
                differs: None,
                picked: None,
                given: BTreeMap::new(),
                cost: Duration::ZERO,
                next: now + AGAIN,
                closed: false,
                rested: None,
            });
            (w.closed, w.rested) = (false, None);
        }
        let mut changed = Vec::new();
        for (key, mut w) in std::mem::take(&mut self.watched_plugins) {
            let closed = !open.contains(&key);
            let more = if closed && w.rested.is_some() {
                self.keep_picked(key, &mut w, now, &mut changed)
            } else {
                self.compare_state(key, &mut w, now, closed, &mut changed)
            };
            if !more && closed && w.picked.is_some() {
                (w.rested, w.differs) = (Some(self.engine.revision), None);
            }
            if more || w.rested.is_some() {
                self.watched_plugins.insert(key, w);
            }
        }
        // Another width makes a plugin again, which can refuse these there: it goes back to the ones they replaced.
        let slots: Vec<_> = changed.iter().map(|(t, slot, _)| (*t, *slot)).collect();
        let before = self.plugin_states_in(&slots);
        let failed = self.store_plugin_states(changed);
        self.keep_replaced_states(before);
        for key in failed {
            // (too large, say: not worth trying again at every look)
            if let Some(w) = self.watched_plugins.get_mut(&key) {
                w.picked = None;
            }
        }
    }

    /// Undo or Redo of something else can bring the session back with the state from before one was
    /// picked in a window that is closed by now: the plugin still has the picked one, which is stored
    /// again. The plugin is read only then. False when it needs no more looks.
    fn keep_picked(&mut self, key: (TrackId, usize), w: &mut Watched, now: Instant, changed: &mut PluginStates) -> bool {
        let Some(p) = &self.player else { return false };
        if w.picked.is_none() || p.state_generation(key.0, key.1) != w.generation {
            w.rested = None;
            return false;
        }
        if w.rested == Some(self.engine.revision) || now < w.next || (self.engine.transport.recording && w.cost > QUICK) {
            return true;
        }
        w.next = now + EVERY.max(w.cost * SHARE);
        let held = held(self.engine.session(), key);
        if held == w.picked || driven(self.engine.session(), key) {
            (w.rested, w.differs) = (Some(self.engine.revision), None);
            return true;
        }
        let started = Instant::now();
        let read = self.read_plugin_states_after(&[key], true, changed, &[]).0.pop();
        w.took(started.elapsed(), read.is_some());
        w.next = now + EVERY.max(w.cost * SHARE);
        // (a plugin can refuse for a moment: the same revision is looked at again)
        let Some((_, _, state)) = read else { return true };
        let read = Some(hashed(&state));
        // One that changed further (its knob turned in the session, say) still has what was picked. It counts once it
        // reads the same twice, as with the window open.
        if read != w.picked && read != held && w.differs != read {
            if w.differs.replace(hashed(&state)).is_none() {
                w.next = now + AGAIN.max(w.cost * SHARE);
                return true;
            }
            (w.picked, w.rested) = (None, None);
            return false;
        }
        if read != held {
            changed.push((key.0, key.1, state));
        }
        (w.picked, w.known, w.differs, w.rested) = (read, read, None, Some(self.engine.revision));
        true
    }

    /// Compares one plugin if it is time to, adding its state to `changed`; false when it needs no
    /// more looks.
    fn compare_state(&mut self, key: (TrackId, usize), w: &mut Watched, now: Instant, closed: bool, changed: &mut PluginStates) -> bool {
        let Some(p) = &self.player else { return false };
        if p.state_generation(key.0, key.1) != w.generation || (closed && w.known.is_none()) {
            return false;
        }
        if closed && !std::mem::replace(&mut w.closed, true) {
            (w.differs, w.next) = (None, now);
        }
        if now < w.next || (self.engine.transport.recording && w.cost > QUICK) {
            return true;
        }
        let started = Instant::now();
        let read = self.read_plugin_states_after(&[key], true, changed, &[]).0.pop();
        w.took(started.elapsed(), read.is_some());
        w.next = now + EVERY.max(w.cost * SHARE);
        // A plugin can refuse for a moment: the look after its window closed is made later then.
        let Some((_, _, state)) = read else { return true };
        let read = hashed(&state);
        let (given, driven) = (given(self.engine.session(), key), driven(self.engine.session(), key));
        let Some(known) = w.known else {
            (w.known, w.given) = (Some(read), given);
            return true;
        };
        if read == known {
            // Undo of something else brings the document back with the state from before it was
            // changed in the window, and the plugin keeps the new one: that is stored again.
            if w.picked == Some(read) && given == w.given && !driven && held(self.engine.session(), key) != Some(read) {
                changed.push((key.0, key.1, state));
            }
            (w.differs, w.given) = (None, given);
            return !closed;
        }
        if w.differs != Some(read) {
            // Soon the first time only: one that differs every time is not worth more reads.
            if w.differs.replace(read).is_none() {
                w.next = now + AGAIN.max(w.cost * SHARE);
                return true;
            }
            return !closed;
        }
        // A saved session doesn't become modified by what it does to the plugin itself.
        let own = given == w.given && !driven;
        // What was picked is still there when the session or its automation moved the plugin further.
        w.picked = (own || w.picked.is_some()).then_some(read);
        if own || self.engine.is_dirty() {
            changed.push((key.0, key.1, state));
        }
        (w.known, w.differs, w.given) = (Some(read), None, given);
        !closed
    }
}

fn insert(s: &soundcraft_model::Session, (track, slot): (TrackId, usize)) -> Option<&Insert> {
    let t = s.track(track)?;
    if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }
}

/// The state the session holds for the plugin (hashed).
fn held(s: &soundcraft_model::Session, key: (TrackId, usize)) -> Option<u64> {
    insert(s, key).and_then(Insert::state_bytes).map(|s| hashed(&s))
}

/// The parameters the session holds for the plugin.
fn given(s: &soundcraft_model::Session, key: (TrackId, usize)) -> BTreeMap<String, f32> {
    insert(s, key).map(|i| i.params.iter().map(|(k, v)| (k.clone(), *v)).collect()).unwrap_or_default()
}

/// Whether automation moves the plugin's parameters while the session plays.
fn driven(s: &soundcraft_model::Session, (track, slot): (TrackId, usize)) -> bool {
    let lane = if slot == soundcraft_mix::INSTRUMENT_SLOT { Some(soundcraft_model::INSTRUMENT_AUTO_SLOT) } else { u8::try_from(slot).ok() };
    let of_plugin = |l: &soundcraft_model::AutomationLane| {
        !l.points.is_empty() && matches!(l.param, soundcraft_model::AutoParam::Plugin { slot, .. } if Some(slot) == lane)
    };
    s.track(track).is_some_and(|t| t.mixer.automation_mode.reads() && t.automation.iter().any(of_plugin))
}
