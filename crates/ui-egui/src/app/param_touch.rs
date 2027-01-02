//! Plugin parameters under someone's hand, for the automation pass ([`SoundApp::write_automation`]).
//!
//! Only two things count as a hand: a gesture a plugin reports from its own open editor, and a
//! control moved in SoundCraft's plugin windows. A value that changes any other way (the plugin's
//! modulation, a preset, a command, automation playing back) is never written into a lane.

use super::{SoundApp, TrackId};
use crate::edit_window::automation_id;
use soundcraft_model::{AutoParam, AutomationMode, INSTRUMENT_AUTO_SLOT, TrackPlugins as _};

/// One parameter someone moved, by track and lane id, while it matters to the pass.
#[derive(Debug, Clone)]
pub(crate) struct ParamTouch {
    /// The plugin it was moved on, by id and state generation: another one in the slot since may
    /// well have a parameter of the same id.
    plugin: (String, u64),
    /// The last value it was given by hand.
    pub(crate) value: f32,
    /// What it was before that: what a lane with no points plays.
    pub(crate) before: f32,
    held: bool,
    /// Moved since the pass last wrote, so a click shorter than a write step is still written.
    fresh: bool,
    /// Grabbed since the pass last wrote: a round that began meanwhile has it from its start.
    grabbed: bool,
    /// Written in this pass: Latch and Write go on writing it.
    latched: bool,
    /// Still held from before a loop wrap: writes nothing until it is let go, like a fader.
    muted: bool,
    /// Moved in one of SoundCraft's own windows, where it is held while the pointer is down.
    panel: bool,
}

pub(crate) type ParamTouches = std::collections::HashMap<(TrackId, String), ParamTouch>;

/// The lane of a parameter of the plugin in `slot` (an insert, or [`soundcraft_mix::INSTRUMENT_SLOT`]).
fn lane_of(slot: usize, param: &str) -> Option<AutoParam> {
    let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { INSTRUMENT_AUTO_SLOT } else { u8::try_from(slot).ok()? };
    Some(AutoParam::Plugin { slot, param: param.to_string() })
}

/// The slot of the plugin a lane is for, from the lane's id.
pub(super) fn slot_of(id: &str) -> Option<usize> {
    match soundcraft_model::parse_auto_param(id)? {
        AutoParam::Plugin { slot: INSTRUMENT_AUTO_SLOT, .. } => Some(soundcraft_mix::INSTRUMENT_SLOT),
        AutoParam::Plugin { slot, .. } => Some(usize::from(slot)),
        _ => None,
    }
}

impl SoundApp {
    /// Takes in what is held in the plugins' own editors. Call before the edits that came with it
    /// reach the session, while that still has each parameter's earlier value.
    pub(crate) fn note_editor_gestures(&mut self, gestures: Vec<(TrackId, usize, soundcraft_dsp::ParamGesture)>) {
        self.prune_linked_echoes();
        let mut held = std::collections::HashSet::new();
        for (t, slot, g) in gestures {
            // From the editor of an instance this slot has since been given a new one for.
            let live = self.player.as_ref().and_then(|p| p.state_generation(t, slot));
            if !g.value.is_finite() || live.is_some_and(|l| l != self.engine.state_generation(t, slot)) {
                continue;
            }
            if let Some(before) = g.before.filter(|_| slot == soundcraft_mix::INSTRUMENT_SLOT) {
                self.note_turned_from(t, &g.id, before);
            }
            let Some(lane) = lane_of(slot, &g.id) else { continue };
            let key = (t, automation_id(&lane));
            // A group member's plugin may answer a linked value with a whole gesture of its own.
            let held_until_now = self.touched_params.get(&key).is_some_and(|p| p.held);
            if !g.held && !held_until_now && self.linked_echoes.is_echo(&(t, slot, g.id.clone()), g.value) {
                continue;
            }
            if g.held {
                held.insert(key.clone());
            }
            self.touch(key, (slot, &lane), (g.before, g.value), g.held, false);
        }
        // Not reported any more: the editor closed, or its plugin was replaced.
        for (key, touch) in &mut self.touched_params {
            if !touch.panel && !held.contains(key) {
                touch.let_go();
            }
        }
    }

    /// A parameter's control was moved to `value` in one of SoundCraft's own plugin windows. Call
    /// before the edit reaches the session.
    pub(crate) fn touch_panel_param(&mut self, t: TrackId, slot: usize, param: &str, value: f32) {
        if let Some(lane) = lane_of(slot, param) {
            let before = self.player.as_ref().and_then(|p| p.editor_param(t, slot, param));
            self.touch((t, automation_id(&lane)), (slot, &lane), (before, value), self.pointer_down, true);
        }
    }

    /// `values` are the parameter's before the move, as far as the live plugin tells, and now.
    fn touch(&mut self, key: (TrackId, String), (slot, lane): (usize, &AutoParam), values: (Option<f32>, f32), held: bool, panel: bool) {
        let (before, value) = values;
        let Some(plugin) = self.plugin_in(key.0, slot) else { return };
        if let Some(touch) = self.touched_params.get_mut(&key).filter(|p| p.plugin == plugin && (p.held || p.latched)) {
            // A control that only stays where it is has nothing new to write once it is let go.
            touch.grabbed |= !touch.held;
            touch.fresh |= !touch.muted && (held || !touch.held || touch.value != value);
            (touch.value, touch.panel) = (value, panel);
            if held {
                touch.held = true;
            } else {
                touch.let_go();
            }
            return;
        }
        // The slot has another plugin since: what the pass kept for the old one ends here.
        if self.touched_params.get(&key).is_some_and(|p| p.plugin != plugin) {
            self.end_lane(&key, self.engine.transport.position);
        }
        let before = self.stored_param(key.0, lane).or(before).unwrap_or(value);
        self.touched_params.insert(key, ParamTouch { plugin, value, before, held, fresh: true, grabbed: true, latched: false, muted: false, panel });
    }

    /// Which plugin is in `slot`: its id and state generation.
    fn plugin_in(&self, t: TrackId, slot: usize) -> Option<(String, u64)> {
        let track = self.engine.session().track(t)?;
        let plugin = if slot == soundcraft_mix::INSTRUMENT_SLOT { track.instrument.as_ref() } else { track.mixer.inserts.get(slot)?.as_ref() }?;
        Some((plugin.plugin.clone(), self.engine.state_generation(t, slot)))
    }

    /// Ends the lanes of parameters whose plugin was taken out or replaced: the curve from before
    /// the pass plays on from `at`, and nothing the old plugin was given is written for the new one.
    pub(crate) fn drop_replaced_params(&mut self, at: soundcraft_time::Samples) {
        let gone: Vec<(TrackId, String)> = self.touched_params.keys().filter(|k| !self.rides_own_plugin(k)).cloned().collect();
        for key in gone {
            self.touched_params.remove(&key);
            self.end_lane(&key, at);
        }
    }

    /// For a command that gives the plugin in a slot other settings (`mix.load_plugin_preset`, `mix.set_plugin_settings`,
    /// and `mix.insert_state` without the generation of a live instance; the first two also its linked copies): the
    /// rides whose plugin is the one in its slot now, for [`Self::keep_rides_given_settings`]. Call before the command.
    pub(crate) fn rides_given_settings(&self, id: &str) -> Option<Vec<(TrackId, String)>> {
        matches!(id, "mix.load_plugin_preset" | "mix.set_plugin_settings" | "mix.insert_state")
            .then(|| self.touched_params.keys().filter(|key| self.rides_own_plugin(key)).cloned().collect())
    }

    /// Other settings give the plugin in a slot another state generation, but it is still the same plugin: a ride on it
    /// goes on, and the value from the hand stays in its lane (presets are never written). `rides` are those
    /// [`Self::rides_given_settings`] found before the command; one whose slot has another plugin since (by id) is left
    /// for [`Self::drop_replaced_params`].
    pub(crate) fn keep_rides_given_settings(&mut self, rides: Option<Vec<(TrackId, String)>>) {
        for key in rides.into_iter().flatten() {
            let Some(now) = slot_of(&key.1).and_then(|slot| self.plugin_in(key.0, slot)) else { continue };
            if let Some(touch) = self.touched_params.get_mut(&key).filter(|touch| touch.plugin.0 == now.0) {
                touch.plugin = now;
            }
        }
    }

    /// A command that moves a plugin takes its automation lanes with it (`mix.insert_transfer`, `mix.insert_move`,
    /// `mix.instrument_transfer`, unless it copies): a ride on that plugin ends here, at the playhead, before its lanes
    /// leave the slot they are written in. Afterwards the pass could not find them to close, and the last value written
    /// would go on to the next point of the lane in its new place. Call before the command runs.
    pub(crate) fn end_rides_of_moved_plugins(&mut self, id: &str, params: &serde_json::Value) {
        let copies = params.get("copy").and_then(serde_json::Value::as_bool) == Some(true);
        // A slot is given as an index or a letter.
        let slot = |key: &str| {
            let v = params.get(key)?;
            match v.as_u64() {
                Some(n) => usize::try_from(n).ok(),
                None => {
                    let s = v.as_str()?.trim().to_ascii_lowercase();
                    match s.as_bytes() {
                        [c @ b'a'..=b'z'] => Some(usize::from(c - b'a')),
                        _ => s.parse().ok(),
                    }
                }
            }
        };
        let moved = self.engine.plugin_slots_moved(id, params);
        // (Matched by the part after `mix.`, so the command-reachability check, which looks for ids quoted in UI code,
        // doesn't take this for a way to run them.)
        let leaving: Vec<(TrackId, usize)> = match id.strip_prefix("mix.").unwrap_or_default() {
            // The plugin at each end moves to the other.
            "insert_move" => {
                let (from, to) = (slot("from"), slot("to"));
                moved.into_iter().filter(|(_, s)| Some(*s) == from || Some(*s) == to).collect()
            }
            // The source first; what it replaces loses its lanes with it, and is not moved.
            "insert_transfer" | "instrument_transfer" if !copies => moved.into_iter().take(1).collect(),
            _ => Vec::new(),
        };
        let at = self.engine.transport.position;
        let rides: Vec<(TrackId, String)> =
            self.touched_params.keys().filter(|(t, lane)| slot_of(lane).is_some_and(|s| leaving.contains(&(*t, s)))).cloned().collect();
        for key in rides {
            self.touched_params.remove(&key);
            self.end_lane(&key, at);
        }
    }

    /// After an Undo or a Redo: a plugin ride whose every segment went with it is over. Its latch, the glide back it was
    /// waiting to write and the lane the pass was writing are let go, so the next write does not carry on as if the
    /// ride were still in the song, with no pin to the curve before it (and, with a new step, no Redo). A ride with an
    /// earlier segment still in the song goes on, as does a knob that is still held: it starts again from the curve as it
    /// is now. What a replaced plugin had is left to [`Self::drop_replaced_params`].
    pub(crate) fn end_undone_param_rides(&mut self) {
        let pass = &self.write_pass;
        let keys: Vec<(TrackId, String)> = self
            .touched_params
            .iter()
            .filter(|(key, touch)| {
                touch.latched || pass.writing.contains_key(*key) || pass.first.contains_key(*key) || pass.returning.iter().any(|r| r.0 == **key)
            })
            .map(|(key, _)| key.clone())
            .filter(|key| self.rides_own_plugin(key))
            .collect();
        for key in keys {
            let Some(param) = AutoParam::parse(&key.1) else { continue };
            let pass = &mut self.write_pass;
            let now = self.engine.session().track(key.0).and_then(|t| t.lane(&param)).map_or(&[][..], |l| &l.points);
            let before = pass.writing.get(&key).or_else(|| pass.returning.iter().find(|r| r.0 == key).map(|r| &r.1));
            // Everything the pass wrote is gone from the lane, or there is no ride in the pass to speak of.
            let untouched = pass.first.get(&key).is_some_and(|lane| lane.points == now);
            // Some of it is not: an earlier round of a loop, or a segment before a locate.
            let ridden = pass.first.contains_key(&key) || before.is_some_and(|lane| lane.points != now);
            if !untouched && ridden {
                continue;
            }
            pass.writing.remove(&key);
            pass.first.remove(&key);
            pass.began.remove(&key);
            pass.newest.remove(&key);
            pass.returning.retain(|r| r.0 != key);
            if let Some(touch) = self.touched_params.get_mut(&key).filter(|touch| !touch.held) {
                touch.latched = false;
                touch.fresh = false;
            }
        }
    }

    /// Whether the slot of a plugin lane still has the plugin whose parameter was touched. True for any other lane.
    pub(super) fn rides_own_plugin(&self, key: &(TrackId, String)) -> bool {
        let Some(slot) = slot_of(&key.1) else { return true };
        self.touched_params.get(key).is_some_and(|p| self.plugin_in(key.0, slot).is_some_and(|now| now == p.plugin))
    }

    /// A plugin parameter's value in the session; a built-in plugin plays its default for one it
    /// doesn't store. A third-party plugin's own value is not known here, and its default may be
    /// far from it.
    fn stored_param(&self, t: TrackId, lane: &AutoParam) -> Option<f32> {
        let AutoParam::Plugin { slot, param } = lane else { return None };
        let plugin = self.engine.session().track(t)?.plugin_at(*slot)?;
        plugin.params.get(param).copied().or_else(|| Some(soundcraft_dsp::plugin_info(&plugin.plugin)?.param(param)?.default))
    }

    /// Whether a lane is of a plugin parameter that is a switch or a list of choices, by the plugin's own description of
    /// it. Its values are steps: the lane must not pass through those between two of them.
    pub(super) fn is_discrete(&self, t: TrackId, lane: &str) -> bool {
        let Some(AutoParam::Plugin { slot, param }) = soundcraft_model::parse_auto_param(lane) else { return false };
        let info = self.engine.session().track(t).and_then(|track| track.plugin_at(slot)).and_then(|i| crate::mix_window::plugin_info(&i.plugin));
        info.and_then(|info| info.param(&param)).is_some_and(|p| matches!(p.unit, soundcraft_dsp::Unit::Toggle | soundcraft_dsp::Unit::Choice))
    }

    /// The value the pass has for a plugin lane now.
    pub(crate) fn plugin_level_now(&self, t: TrackId, param: &str) -> Option<f32> {
        let touched = self.touched_params.get(&(t, param.to_string())).map(|p| p.value);
        touched.or_else(|| self.stored_param(t, &soundcraft_model::parse_auto_param(param)?))
    }

    /// The pointer is up: nothing in SoundCraft's own windows is held.
    pub(crate) fn release_panel_params(&mut self) {
        if !self.pointer_down {
            self.touched_params.values_mut().filter(|p| p.panel).for_each(ParamTouch::let_go);
        }
    }

    /// The plugin lanes the pass writes now, by the track's mode. Unlike a fader, a parameter
    /// nobody touched is not written in Write: a plugin has hundreds, and most have no lane.
    pub(crate) fn plugin_points(&mut self, points: &mut Vec<(TrackId, String, f32, AutomationMode)>) {
        use AutomationMode as M;
        let session = self.engine.session();
        self.touched_params.retain(|(t, id), touch| {
            let Some(AutoParam::Plugin { slot, param }) = soundcraft_model::parse_auto_param(id) else { return false };
            let Some(track) = session.track(*t) else { return false };
            let Some(info) = track.plugin_at(slot).and_then(|i| crate::mix_window::plugin_info(&i.plugin)) else { return false };
            let Some(info) = info.param(&param) else { return false };
            let now = !touch.muted && (touch.held || touch.fresh);
            (touch.fresh, touch.grabbed) = (false, false);
            let mode = track.mixer.automation_mode;
            let writes = match mode {
                M::Touch => now,
                M::Write | M::Latch | M::TouchLatch => now || touch.latched,
                _ => false,
            };
            if writes && info.automatable {
                touch.latched = true;
                points.push((*t, id.to_string(), touch.value, mode));
            } else if mode != M::Touch {
                // Not a writing mode: one switched to later starts from what is held then.
                (touch.before, touch.latched) = (touch.value, false);
            }
            true
        });
    }

    /// No pass is running: only what is still held is kept, and starts the next pass from the
    /// value it has.
    pub(crate) fn settle_params(&mut self) {
        self.touched_params.retain(|_, p| p.held);
        for p in self.touched_params.values_mut() {
            (p.before, p.fresh, p.grabbed, p.latched, p.muted) = (p.value, false, false, false, false);
        }
    }

    /// Whether a plugin control was grabbed or moved since the pass last wrote, so that a pass ending now still has
    /// its first point to write.
    pub(crate) fn params_pending(&self) -> bool {
        self.touched_params.values().any(|p| p.fresh && !p.muted)
    }

    /// Whether the pass wrote a plugin lane, so Stop has it to finish.
    pub(crate) fn params_written(&self) -> bool {
        self.touched_params.values().any(|p| p.latched)
    }

    /// The loop wrapped: outside Write, a lane is written again only once touched again. One
    /// grabbed since the last write goes into the new round.
    pub(crate) fn wrap_params(&mut self) {
        let session = self.engine.session();
        for ((t, _), p) in &mut self.touched_params {
            if session.track(*t).is_none_or(|t| t.mixer.automation_mode != AutomationMode::Write) {
                (p.latched, p.fresh, p.muted) = (false, p.fresh && p.grabbed, p.held && !p.grabbed);
            }
        }
    }
}

impl ParamTouch {
    fn let_go(&mut self) {
        (self.held, self.muted) = (false, false);
    }
}

#[cfg(test)]
mod tests {
    use super::{SoundApp, TrackId};
    use serde_json::json;
    use soundcraft_dsp::ParamGesture;
    use soundcraft_mix::INSTRUMENT_SLOT;
    use soundcraft_model::{AutomationLane, parse_auto_param};
    use soundcraft_time::Samples;
    use std::sync::{Arc, Mutex};

    const THRESHOLD: &str = "plugin:b:threshold";
    /// The old curve, and the static value under it.
    const OLD: f32 = -40.0;

    /// The demo's Kick in `mode`, playing from 1 s, with a compressor in insert B whose threshold
    /// has a flat lane. Returns the samples per second too.
    fn playing(mode: &str) -> (SoundApp, TrackId, Samples) {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        let sec = i64::from(app.engine.session().sample_rate.hz());
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor", "params": {"threshold": OLD}})).unwrap();
        for at in [0, 16 * sec] {
            app.run("automation.set_point", json!({"track": kick.0, "param": THRESHOLD, "at": at, "value": OLD})).unwrap();
        }
        app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": mode})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        frames(&mut app, 20);
        (app, kick, sec)
    }

    /// Plays on for `n` UI frames of 50 ms.
    fn frames(app: &mut SoundApp, n: usize) {
        for _ in 0..n {
            app.handle_transport(0.05);
            app.write_automation();
        }
    }

    fn stop(app: &mut SoundApp) -> Samples {
        app.run("transport.stop", json!({})).unwrap();
        frames(app, 1);
        app.engine.transport.position
    }

    /// What one poll of a plugin's editor brings while a hand moves its threshold.
    fn turn(app: &mut SoundApp, t: TrackId, value: f32, held: bool) {
        app.note_editor_gestures(vec![(t, 1, ParamGesture { id: "threshold".into(), value, before: None, held })]);
        app.store_editor_changes(vec![(t, 1, "threshold".into(), value)], Vec::new());
    }

    fn lane(app: &SoundApp, t: TrackId, id: &str) -> Option<AutomationLane> {
        app.engine.session().track(t).unwrap().lane(&parse_auto_param(id).unwrap()).cloned()
    }

    fn at(app: &SoundApp, t: TrackId, pos: Samples) -> f32 {
        lane(app, t, THRESHOLD).unwrap().value_at(pos, 0.0)
    }

    #[test]
    fn touch_writes_a_knob_only_while_it_is_held() {
        let (mut app, kick, sec) = playing("touch");
        let steps = app.engine.undo_history().len();
        let grabbed = app.engine.transport.position;
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 10);
        turn(&mut app, kick, -10.0, true);
        frames(&mut app, 10);
        turn(&mut app, kick, -10.0, false);
        let released = app.engine.transport.position;
        frames(&mut app, 20);
        stop(&mut app);
        assert_eq!(at(&app, kick, grabbed - 1), OLD);
        assert_eq!(at(&app, kick, grabbed + sec / 4), -20.0);
        assert_eq!(at(&app, kick, released), -10.0);
        assert_eq!(at(&app, kick, released + sec / 2), OLD, "back on the old curve");
        assert_eq!(app.engine.undo_history().len(), steps + 1, "the pass and the turn driving it are one step");
    }

    /// The engine reads an insert's lane at the time of the sound the insert gets, which the plugins
    /// before it can make late.
    #[test]
    fn a_knob_behind_a_late_plugin_is_written_where_its_sound_is() {
        for mode in ["touch", "latch", "write"] {
            let (mut app, kick, sec) = playing(mode);
            let late = sec / 4;
            app.meter_snapshot.tracks.entry(kick).or_default().late.inserts[1] = late;
            let grabbed = app.engine.transport.position;
            turn(&mut app, kick, -20.0, true);
            frames(&mut app, 20);
            let end = stop(&mut app);
            let step = sec / 10;
            assert_eq!(at(&app, kick, grabbed - late - 1), OLD, "{mode}");
            assert_eq!(at(&app, kick, grabbed - late + step), -20.0, "{mode}: from the sound heard at the grab");
            assert_eq!(at(&app, kick, end - late), -20.0, "{mode}");
            // A Write lane has no step back at Stop.
            if mode != "write" {
                assert_eq!(at(&app, kick, end - late + step), OLD, "{mode}: the sound after the stop keeps its curve");
            }
        }
    }

    /// The delay before a plugin can change during playback, which moves the sound its knobs act on.
    #[test]
    fn a_ride_goes_on_and_ends_right_when_the_delay_before_it_changes() {
        for mode in ["touch", "latch"] {
            for (first, then) in [(0, 4), (4, 0), (4, 8)] {
                let (mut app, kick, sec) = playing(mode);
                let late = |d: Samples| if d == 0 { 0 } else { sec / d };
                let delay = |app: &mut SoundApp, d| app.meter_snapshot.tracks.entry(kick).or_default().late.inserts[1] = late(d);
                // The old curve has points all along, also in the part a shorter delay skips.
                for i in 1..160 {
                    app.run("automation.set_point", json!({"track": kick.0, "param": THRESHOLD, "at": i * sec / 10, "value": OLD})).unwrap();
                }
                delay(&mut app, first);
                let grabbed = app.engine.transport.position;
                turn(&mut app, kick, -20.0, true);
                frames(&mut app, 20);
                delay(&mut app, then);
                frames(&mut app, 1);
                let end = stop(&mut app) - late(then);
                let step = sec / 10;
                let mut pos = grabbed - late(first) + step;
                while pos < end + sec {
                    let want = if pos <= end { -20.0 } else { OLD };
                    if (pos - end).abs() > step {
                        assert_eq!(at(&app, kick, pos), want, "{mode}, {first} to {then}: {} after the stop", pos - end);
                    }
                    pos += step / 7;
                }
            }
        }
    }

    /// The replaced plugin's ride ends where the sound is, and the loop's end still gets the old curve.
    #[test]
    fn a_plugin_replaced_behind_a_late_one_ends_its_ride_where_its_sound_is() {
        let (mut app, kick, sec) = playing("latch");
        let late = sec / 4;
        app.meter_snapshot.tracks.entry(kick).or_default().late.inserts[1] = late;
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 10);
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor", "params": {"threshold": -3.0}})).unwrap();
        let replaced = app.engine.transport.position;
        frames(&mut app, 20);
        stop(&mut app);
        assert_eq!(at(&app, kick, replaced - late - sec / 20), -20.0, "the ride up to there stays");
        assert_eq!(at(&app, kick, replaced - late + sec / 10), OLD, "nobody touched the new plugin");
    }

    /// The first click of a pass, polled in the frame of Stop or before its first write step, is still written.
    #[test]
    fn a_first_click_followed_at_once_by_stop_is_written() {
        for mode in ["touch", "latch"] {
            for held in [false, true] {
                let (mut app, kick, _) = playing(mode);
                let before = lane(&app, kick, THRESHOLD);
                turn(&mut app, kick, -20.0, held);
                let end = stop(&mut app);
                assert_ne!(lane(&app, kick, THRESHOLD), before, "{mode}, held {held}: the click wrote its point");
                assert_eq!(at(&app, kick, end), -20.0, "{mode}, held {held}");
                assert_eq!(at(&app, kick, end - 1), OLD, "{mode}, held {held}: the old curve up to it");
                assert_eq!(at(&app, kick, end + 1), OLD, "{mode}, held {held}: and from it on");
                assert!(!app.params_written() && app.touched_params.values().all(|p| !p.fresh), "{mode}: the pass is over");
            }
        }
    }

    /// One poll of a plugin's editor for a parameter of the plugin in `slot`.
    fn turn_in(app: &mut SoundApp, t: TrackId, slot: usize, id: &str, value: f32, held: bool) {
        app.note_editor_gestures(vec![(t, slot, ParamGesture { id: id.into(), value, before: None, held })]);
        app.store_editor_changes(vec![(t, slot, id.into(), value)], Vec::new());
    }

    /// A list of choices and a switch have steps: a lane never plays a position between two of them, while a hand
    /// sets them, or when it lets go in Touch.
    #[test]
    fn a_choice_or_switch_steps_and_never_passes_through_the_values_between() {
        // The 7-band EQ's Low Cut Slope has four choices, its Low Cut is a switch.
        for (id, from, to) in [("hpf_slope", 1.0, 3.0), ("hpf_slope", 3.0, 1.0), ("hpf_on", 0.0, 1.0)] {
            for mode in ["touch", "latch", "write"] {
                let (mut app, kick, sec) = playing(mode);
                app.run("mix.insert", json!({"track": kick.0, "slot": 2, "plugin": "eq_7band", "params": {id: from}})).unwrap();
                let lane_id = format!("plugin:c:{id}");
                for at in [0, 16 * sec] {
                    app.run("automation.set_point", json!({"track": kick.0, "param": lane_id, "at": at, "value": from})).unwrap();
                }
                let grabbed = app.engine.transport.position;
                for _ in 0..3 {
                    turn_in(&mut app, kick, 2, id, to, true);
                    frames(&mut app, 4);
                    turn_in(&mut app, kick, 2, id, from, true);
                    frames(&mut app, 4);
                }
                turn_in(&mut app, kick, 2, id, to, true);
                frames(&mut app, 4);
                turn_in(&mut app, kick, 2, id, to, false);
                frames(&mut app, 20);
                let end = stop(&mut app);
                let written = lane(&app, kick, &lane_id).unwrap();
                let mut seen = Vec::new();
                for pos in (grabbed - sec / 10..end + sec).step_by(11) {
                    let v = written.value_at(pos, 0.0);
                    assert!(v == from || v == to, "{id} {mode}: {v} at {} after the grab", pos - grabbed);
                    seen.push(v);
                }
                assert!(seen.contains(&to) && seen.contains(&from), "{id} {mode}: both ends are played");
            }
        }
    }

    /// Undo takes the whole ride back: the knob writes nothing more of it, and the lane stays as it was before the
    /// ride, with nothing of it left to recreate the first point or to cost the Redo.
    #[test]
    fn undoing_the_whole_ride_ends_it() {
        for mode in ["touch", "latch", "write"] {
            for empty in [false, true] {
                let (mut app, kick, sec) = playing(mode);
                if empty {
                    app.run("automation.clear", json!({"track": kick.0, "param": THRESHOLD, "start": 0, "end": 40 * sec})).unwrap();
                }
                let before = lane(&app, kick, THRESHOLD);
                turn(&mut app, kick, -20.0, true);
                frames(&mut app, 10);
                turn(&mut app, kick, -20.0, false);
                frames(&mut app, 2);
                assert_ne!(lane(&app, kick, THRESHOLD), before, "{mode}: there was a ride to take back");
                app.run("edit.undo", json!({})).unwrap();
                assert_eq!(lane(&app, kick, THRESHOLD), before, "{mode}, empty: {empty}");
                frames(&mut app, 6);
                assert_eq!(lane(&app, kick, THRESHOLD), before, "{mode}, empty: {empty}: nothing of the ride is written again");
                stop(&mut app);
                assert_eq!(lane(&app, kick, THRESHOLD), before, "{mode}, empty: {empty}: nor at Stop");
                // A Write track's faders go on writing, which is a new step.
                if mode != "write" {
                    assert!(app.engine.can_redo(), "{mode}, empty: {empty}: Redo is still there");
                    app.run("edit.redo", json!({})).unwrap();
                    assert_ne!(lane(&app, kick, THRESHOLD), before, "{mode}, empty: {empty}: and brings the ride back");
                }
            }
        }
    }

    /// Only the newest segment of a ride that a locate split is taken back: the earlier one stays, and the ride goes on.
    #[test]
    fn undoing_the_newest_segment_of_a_ride_leaves_it_going_on() {
        let (mut app, kick, sec) = playing("latch");
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 10);
        let first = app.engine.transport.position;
        app.run("transport.locate", json!({"at": 3 * sec})).unwrap();
        frames(&mut app, 10);
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(at(&app, kick, first - sec / 20), -20.0, "the earlier segment stays");
        assert!(app.touched_params[&(kick, THRESHOLD.to_string())].latched, "and the ride with it");
        frames(&mut app, 6);
        assert_eq!(at(&app, kick, app.engine.transport.position), -20.0, "it is written again");
    }

    #[test]
    fn latch_and_write_go_on_from_the_first_move() {
        for mode in ["latch", "write"] {
            let (mut app, kick, sec) = playing(mode);
            let before = lane(&app, kick, THRESHOLD);
            frames(&mut app, 5);
            assert_eq!(lane(&app, kick, THRESHOLD), before, "{mode}: nothing is written before a hand moves it");
            turn(&mut app, kick, -20.0, true);
            frames(&mut app, 4);
            turn(&mut app, kick, -20.0, false);
            frames(&mut app, 20);
            let end = stop(&mut app);
            assert_eq!(at(&app, kick, end - sec / 4), -20.0, "{mode}");
            if mode == "latch" {
                assert_eq!(at(&app, kick, end + 1), OLD, "the old curve plays on after Stop");
            }
            assert!(lane(&app, kick, "plugin:b:ratio").is_none(), "{mode}: a parameter nobody moved gets no lane");
        }
    }

    #[test]
    fn a_value_no_hand_moved_is_never_written() {
        for mode in ["touch", "latch", "write"] {
            let (mut app, kick, _) = playing(mode);
            let before = lane(&app, kick, THRESHOLD);
            for v in [-30.0, -5.0, -25.0] {
                // The plugin's own modulation, then a command.
                app.store_editor_changes(vec![(kick, 1, "threshold".into(), v)], Vec::new());
                frames(&mut app, 2);
                app.run("mix.insert_param", json!({"track": kick.0, "slot": 1, "param": "threshold", "value": v - 1.0})).unwrap();
                frames(&mut app, 2);
            }
            stop(&mut app);
            assert_eq!(lane(&app, kick, THRESHOLD), before, "{mode}");
        }
    }

    #[test]
    fn a_knob_turned_while_stopped_or_in_read_does_not_start_a_later_pass() {
        let (mut app, kick, _) = playing("read");
        let before = lane(&app, kick, THRESHOLD);
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 2);
        turn(&mut app, kick, -20.0, false);
        frames(&mut app, 2);
        app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "latch"})).unwrap();
        frames(&mut app, 4);
        stop(&mut app);
        turn(&mut app, kick, -15.0, true);
        turn(&mut app, kick, -15.0, false);
        frames(&mut app, 1);
        app.run("transport.play", json!({})).unwrap();
        frames(&mut app, 4);
        stop(&mut app);
        assert_eq!(lane(&app, kick, THRESHOLD), before);
    }

    #[test]
    fn a_knob_held_over_the_loop_end_writes_nothing_until_it_is_grabbed_again() {
        let (mut app, kick, sec) = playing("touch");
        stop(&mut app);
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 2 * sec, "end": 4 * sec})).unwrap();
        app.run("options.loop_playback", json!({"value": true})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        frames(&mut app, 30);
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 20);
        assert!(app.engine.transport.position < 3 * sec, "the loop wrapped");
        turn(&mut app, kick, -15.0, true);
        frames(&mut app, 4);
        let wrapped = app.engine.transport.position;
        assert_eq!(at(&app, kick, wrapped - sec / 10), OLD);
        // Let go and grabbed again between two polls.
        let gesture = |value, held| (kick, 1, ParamGesture { id: "threshold".into(), value, before: None, held });
        app.note_editor_gestures(vec![gesture(-15.0, false), gesture(-12.0, true)]);
        app.store_editor_changes(vec![(kick, 1, "threshold".into(), -12.0)], Vec::new());
        frames(&mut app, 4);
        assert_eq!(at(&app, kick, app.engine.transport.position), -12.0, "grabbed again");
    }

    #[test]
    fn a_control_in_our_own_window_writes_while_the_pointer_holds_it() {
        let (mut app, _, sec) = playing("touch");
        let synth = app.run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        let t = TrackId(synth);
        let info = soundcraft_dsp::plugin_info(&app.engine.session().track(t).unwrap().instrument.as_ref().unwrap().plugin).unwrap();
        let p = info.params.iter().find(|p| p.choices.is_empty() && p.automatable).unwrap();
        let (id, moved) = (format!("plugin:instrument:{}", p.id), if p.default == p.max { p.min } else { p.max });
        app.run("mix.automation_mode", json!({"tracks": ["Synth"], "mode": "touch"})).unwrap();
        app.pointer_down = true;
        app.touch_panel_param(t, INSTRUMENT_SLOT, p.id, moved);
        app.run("mix.instrument_param", json!({"track": synth, "param": p.id, "value": moved})).unwrap();
        frames(&mut app, 10);
        app.pointer_down = false;
        let released = app.engine.transport.position;
        frames(&mut app, 20);
        stop(&mut app);
        let lane = lane(&app, t, &id).expect("the instrument's parameter has a lane");
        assert_eq!(lane.value_at(released, 0.0), moved);
        assert_eq!(lane.value_at(released + sec / 2, 0.0), p.default, "back at the value it had before the pass");
    }

    #[test]
    fn a_plugin_put_in_the_slot_meanwhile_does_not_take_over_the_ride() {
        for mode in ["touch", "latch", "write"] {
            let (mut app, kick, sec) = playing(mode);
            turn(&mut app, kick, -20.0, true);
            frames(&mut app, 4);
            app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor", "params": {"threshold": -3.0}})).unwrap();
            let replaced = app.engine.transport.position;
            frames(&mut app, 40);
            assert!(stop(&mut app) > replaced + sec);
            assert_eq!(at(&app, kick, replaced - sec / 20), -20.0, "{mode}: the ride up to there stays");
            assert_eq!(at(&app, kick, replaced + sec), OLD, "{mode}: nobody touched the new plugin");
        }
    }

    /// Settings given to the same plugin (a preset picked in SoundCraft's own menu, for it and its linked copies) give
    /// its slot another state generation, but nothing was replaced: the ride goes on, and a let-go knob keeps the hand's
    /// value in Latch and Write, as it does for a preset picked in the plugin's own window. (`mix.insert_state` without
    /// a generation gives a state the same way, and works on a built-in plugin.)
    #[test]
    fn settings_given_to_the_same_plugin_do_not_end_its_ride() {
        for mode in ["latch", "write"] {
            let (mut app, kick, sec) = playing(mode);
            turn(&mut app, kick, -20.0, true);
            frames(&mut app, 4);
            turn(&mut app, kick, -20.0, false);
            frames(&mut app, 4);
            let generation = app.engine.state_generation(kick, 1);
            app.run("mix.insert_state", json!({"track": kick.0, "slot": 1, "state": null})).unwrap();
            assert_ne!(app.engine.state_generation(kick, 1), generation, "{mode}: the slot's state is another one");
            let given = app.engine.transport.position;
            frames(&mut app, 20);
            let end = stop(&mut app);
            assert!(end > given + sec / 2);
            for pos in [given + sec / 20, given + sec / 2, end] {
                assert_eq!(at(&app, kick, pos), -20.0, "{mode}: the hand's value stays after the settings, {} after", pos - given);
            }
        }
    }

    /// A plugin moved here from another slot brings its lane along: the old curve isn't put in it.
    #[test]
    fn a_plugin_moved_into_the_slot_and_touched_at_once_rides_from_its_own_lane() {
        for mode in ["touch", "latch"] {
            let (mut app, kick, sec) = playing(mode);
            app.run("mix.insert", json!({"track": kick.0, "slot": 3, "plugin": "compressor"})).unwrap();
            for at in [0, 16 * sec] {
                app.run("automation.set_point", json!({"track": kick.0, "param": "plugin:d:threshold", "at": at, "value": -5.0})).unwrap();
            }
            turn(&mut app, kick, -20.0, true);
            frames(&mut app, 4);
            app.run("mix.insert_transfer", json!({"track": kick.0, "slot": 3, "to_track": kick.0, "to_slot": 1})).unwrap();
            turn(&mut app, kick, -30.0, true);
            frames(&mut app, 4);
            turn(&mut app, kick, -30.0, false);
            let end = stop(&mut app);
            assert_eq!(at(&app, kick, end + 1), -5.0, "{mode}");
            assert!(lane(&app, kick, THRESHOLD).unwrap().points.iter().all(|p| p.value != OLD), "{mode}: a point of the old curve");
        }
    }

    /// A plugin moved in and taken back by Undo leaves the lane the pass's own.
    #[test]
    fn a_move_taken_back_leaves_the_ride_its_lane() {
        let (mut app, kick, sec) = playing("latch");
        app.run("mix.insert", json!({"track": kick.0, "slot": 3, "plugin": "compressor"})).unwrap();
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 4);
        app.run("mix.insert_transfer", json!({"track": kick.0, "slot": 3, "to_track": kick.0, "to_slot": 1})).unwrap();
        app.run("edit.undo", json!({})).unwrap();
        frames(&mut app, 4);
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
        let replaced = app.engine.transport.position;
        frames(&mut app, 4);
        assert_eq!(at(&app, kick, replaced + sec / 10), OLD, "the old curve plays on");
    }

    /// Its lane may even have a point where the pass wrote last.
    #[test]
    fn a_moved_plugins_lane_is_its_own_also_with_a_point_where_the_ride_was() {
        for mode in ["touch", "latch"] {
            let (mut app, kick, _) = playing(mode);
            turn(&mut app, kick, -20.0, true);
            frames(&mut app, 4);
            app.run("mix.insert", json!({"track": kick.0, "slot": 3, "plugin": "compressor"})).unwrap();
            let last = *app.write_pass.newest.values().next().unwrap();
            app.run("automation.set_point", json!({"track": kick.0, "param": "plugin:d:threshold", "at": last, "value": -5.0})).unwrap();
            app.run("mix.insert_transfer", json!({"track": kick.0, "slot": 3, "to_track": kick.0, "to_slot": 1})).unwrap();
            let moved = lane(&app, kick, THRESHOLD);
            frames(&mut app, 4);
            stop(&mut app);
            assert_eq!(lane(&app, kick, THRESHOLD), moved, "{mode}");
        }
    }

    /// A plugin moved while its knob is ridden takes its lane along: the ride is finished there, and what was written
    /// last does not play on to the next point of the lane, or for the rest of the song.
    #[test]
    fn a_plugin_moved_during_its_ride_leaves_its_lane_finished() {
        for mode in ["touch", "latch", "write"] {
            // (Its name is split, as in the other tests here, so the command-reachability check doesn't count it.)
            for command in ["mix.insert_transfer", concat!("mix.", "insert_move")] {
                let (mut app, kick, sec) = playing(mode);
                // Nothing after the ride to end it.
                app.run("automation.clear", json!({"track": kick.0, "param": THRESHOLD, "start": 0, "end": 40 * sec})).unwrap();
                turn(&mut app, kick, -20.0, true);
                frames(&mut app, 10);
                let params = if command.ends_with("insert_move") {
                    json!({"track": kick.0, "from": 1, "to": 3})
                } else {
                    json!({"track": kick.0, "slot": 1, "to_track": kick.0, "to_slot": 3})
                };
                app.run(command, params).unwrap();
                let moved = app.engine.transport.position;
                let now = app.engine.session().track(kick).unwrap().mixer.inserts[3].as_ref().map(|i| i.plugin.clone());
                assert_eq!(now.as_deref(), Some("compressor"), "{mode}, {command}: it is in slot D now");
                frames(&mut app, 10);
                let end = stop(&mut app);
                let there = |app: &SoundApp, pos| lane(app, kick, "plugin:d:threshold").unwrap().value_at(pos, f32::NAN);
                assert_eq!(there(&app, moved - sec / 20), -20.0, "{mode}, {command}: the ride up to the move");
                for pos in [moved + sec / 10, end, end + sec, 30 * sec] {
                    assert_eq!(there(&app, pos), OLD, "{mode}, {command}: back on what it had, {} after the move", pos - moved);
                }
            }
        }
    }

    #[test]
    fn a_plugin_moved_to_a_track_during_its_ride_leaves_its_lane_finished() {
        let (mut app, kick, sec) = playing("latch");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.automation_mode", json!({"tracks": ["Snare"], "mode": "latch"})).unwrap();
        app.run("automation.clear", json!({"track": kick.0, "param": THRESHOLD, "start": 0, "end": 40 * sec})).unwrap();
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 10);
        app.run("mix.insert_transfer", json!({"track": kick.0, "slot": 1, "to_track": snare.0, "to_slot": 3})).unwrap();
        let moved = app.engine.transport.position;
        frames(&mut app, 10);
        let end = stop(&mut app);
        let there = |pos| lane(&app, snare, "plugin:d:threshold").unwrap().value_at(pos, f32::NAN);
        assert_eq!(there(moved - sec / 20), -20.0);
        assert_eq!((there(moved + sec), there(end + sec)), (OLD, OLD));
    }

    /// An instrument on its own track in Touch, and its first knob: its id, its lane's id, its default
    /// and another value.
    fn synth(app: &mut SoundApp, name: &str) -> (TrackId, String, String, f32, f32) {
        let t = TrackId(app.run("track.new", json!({"name": name, "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap());
        app.run("mix.automation_mode", json!({"tracks": [name], "mode": "touch"})).unwrap();
        let info = soundcraft_dsp::plugin_info(&app.engine.session().track(t).unwrap().instrument.as_ref().unwrap().plugin).unwrap();
        let p = info.params.iter().find(|p| p.choices.is_empty() && p.automatable).unwrap();
        (t, p.id.to_string(), format!("plugin:instrument:{}", p.id), p.default, if p.default == p.max { p.min } else { p.max })
    }

    /// Turns an instrument's knob to `value` for `n` frames; the button stays down.
    fn turn_synth(app: &mut SoundApp, t: TrackId, knob: &str, value: f32, n: usize) {
        app.pointer_down = true;
        app.touch_panel_param(t, INSTRUMENT_SLOT, knob, value);
        app.run("mix.instrument_param", json!({"track": t.0, "param": knob, "value": value})).unwrap();
        frames(app, n);
    }

    #[test]
    fn stop_cuts_the_glide_of_an_instruments_knob_too() {
        let (mut app, _, _) = playing("touch");
        let (t, knob, id, default, moved) = synth(&mut app, "Synth");
        turn_synth(&mut app, t, &knob, moved, 10);
        app.pointer_down = false;
        frames(&mut app, 2);
        let end = stop(&mut app);
        assert_eq!(lane(&app, t, &id).unwrap().value_at(end + 1, 0.0), default, "back on the old value after Stop");
    }

    /// As for an insert: its lane may even have a point where the pass wrote last.
    #[test]
    fn a_moved_instruments_lane_is_its_own_also_with_a_point_where_the_ride_was() {
        let (mut app, _, _) = playing("touch");
        let (t, knob, id, _, moved) = synth(&mut app, "Synth");
        let (other, ..) = synth(&mut app, "Other");
        turn_synth(&mut app, t, &knob, moved, 4);
        let last = *app.write_pass.newest.values().next().unwrap();
        app.run("automation.set_point", json!({"track": other.0, "param": id, "at": last, "value": moved})).unwrap();
        app.run("mix.instrument_transfer", json!({"track": other.0, "to_track": t.0})).unwrap();
        let brought = lane(&app, t, &id);
        assert_eq!(brought.as_ref().unwrap().points.len(), 1);
        app.pointer_down = false;
        frames(&mut app, 4);
        stop(&mut app);
        assert_eq!(lane(&app, t, &id), brought);
    }

    #[test]
    fn an_instrument_moved_during_its_ride_leaves_its_lane_finished() {
        let (mut app, _, sec) = playing("touch");
        let (t, knob, id, default, moved_to) = synth(&mut app, "Synth");
        let (other, ..) = synth(&mut app, "Other");
        turn_synth(&mut app, t, &knob, moved_to, 10);
        app.run("mix.instrument_transfer", json!({"track": t.0, "to_track": other.0})).unwrap();
        let moved = app.engine.transport.position;
        app.pointer_down = false;
        frames(&mut app, 10);
        let end = stop(&mut app);
        let there = |pos| lane(&app, other, &id).unwrap().value_at(pos, f32::NAN);
        assert_eq!(there(moved - sec / 20), moved_to, "the ride up to the move");
        for pos in [moved + sec / 10, end, end + sec, 30 * sec] {
            assert_eq!(there(pos), default, "back on what it had, {} after the move", pos - moved);
        }
    }

    /// The plugin is replaced and the loop wraps, or the playhead is moved, before the pass writes again.
    #[test]
    fn a_plugin_replaced_just_before_the_playhead_jumps_gets_nothing_of_the_ride() {
        for mode in ["touch", "latch", "write"] {
            for moved_in in [false, true] {
                for jump in ["loop", "locate"] {
                    let (mut app, kick, sec) = playing(mode);
                    stop(&mut app);
                    app.run("mix.insert", json!({"track": kick.0, "slot": 3, "plugin": "compressor"})).unwrap();
                    app.run("automation.set_point", json!({"track": kick.0, "param": "plugin:d:threshold", "at": 0, "value": -5.0})).unwrap();
                    app.run("edit.select", json!({"tracks": ["Kick"], "start": 2 * sec, "end": 4 * sec})).unwrap();
                    app.run("options.loop_playback", json!({"value": true})).unwrap();
                    app.run("transport.play", json!({})).unwrap();
                    frames(&mut app, 30);
                    turn(&mut app, kick, -20.0, true);
                    while app.engine.transport.position < 4 * sec - sec / 12 {
                        frames(&mut app, 1);
                    }
                    let ridden = app.engine.transport.position;
                    if moved_in {
                        app.run("mix.insert_transfer", json!({"track": kick.0, "slot": 3, "to_track": kick.0, "to_slot": 1})).unwrap();
                    } else {
                        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
                    }
                    let own = lane(&app, kick, THRESHOLD);
                    if jump == "loop" {
                        while app.engine.transport.position >= ridden {
                            app.handle_transport(0.05);
                        }
                    } else {
                        app.run("transport.locate", json!({"at": 3 * sec})).unwrap();
                    }
                    frames(&mut app, 2);
                    let what = format!("{mode}, moved in: {moved_in}, {jump}");
                    if moved_in {
                        assert_eq!(lane(&app, kick, THRESHOLD), own, "{what}");
                    } else {
                        assert_eq!(at(&app, kick, ridden - sec / 5), -20.0, "{what}: the ride stays");
                        assert_eq!(at(&app, kick, 4 * sec), OLD, "{what}");
                        assert_ne!(at(&app, kick, 4 * sec - 1), -20.0, "{what}: the old plugin's value went to the new one");
                    }
                }
            }
        }
    }

    #[test]
    fn a_plugin_replaced_while_its_knob_glides_back_leaves_the_old_curve() {
        let (mut app, kick, sec) = playing("touch");
        let next = app.engine.transport.position + sec / 2;
        for (at, value) in [(next, -33.0), (next + 1, OLD)] {
            app.run("automation.set_point", json!({"track": kick.0, "param": THRESHOLD, "at": at, "value": value})).unwrap();
        }
        let before = lane(&app, kick, THRESHOLD).unwrap();
        turn(&mut app, kick, -20.0, true);
        while app.engine.transport.position < next - sec / 10 {
            frames(&mut app, 1);
        }
        turn(&mut app, kick, -20.0, false);
        frames(&mut app, 1);
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
        frames(&mut app, 1);
        let end = stop(&mut app);
        let now = lane(&app, kick, THRESHOLD).unwrap();
        for at in [end + 1, end + sec / 20, end + sec / 5, end + sec] {
            assert_eq!(now.value_at(at, 0.0), before.value_at(at, 0.0), "{at}, stopped at {end}");
        }
    }

    #[test]
    fn a_ride_that_went_back_over_its_start_still_ends_with_its_plugin() {
        let (mut app, kick, sec) = playing("write");
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 10);
        app.run("transport.locate", json!({"at": 0})).unwrap();
        // Short of the first ride: Write starts afresh where it lands, so that ride is part of the curve there.
        frames(&mut app, 30);
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
        let replaced = app.engine.transport.position;
        frames(&mut app, 4);
        assert_eq!((at(&app, kick, replaced - sec / 10), at(&app, kick, replaced + sec / 10)), (-20.0, OLD));
    }

    /// The session is sent to the player before the pass next writes and lets the old plugin's lane go.
    #[test]
    fn the_player_gets_a_moved_plugins_lane_whole() {
        let (mut app, kick, _) = playing("latch");
        app.run("mix.insert", json!({"track": kick.0, "slot": 3, "plugin": "compressor"})).unwrap();
        app.run("automation.set_point", json!({"track": kick.0, "param": "plugin:d:threshold", "at": 0, "value": -5.0})).unwrap();
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 4);
        app.run("mix.insert_transfer", json!({"track": kick.0, "slot": 3, "to_track": kick.0, "to_slot": 1})).unwrap();
        let played = app.session_to_play();
        let param = parse_auto_param(THRESHOLD).unwrap();
        assert_eq!(played.track(kick).unwrap().lane(&param).cloned(), lane(&app, kick, THRESHOLD));
    }

    #[test]
    fn a_linked_value_echoed_by_the_plugin_is_not_a_hand() {
        let (mut app, kick, _) = playing("touch");
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 4);
        turn(&mut app, kick, -20.0, false);
        frames(&mut app, 20);
        app.run("mix.insert_param", json!({"track": kick.0, "slot": 1, "param": "threshold", "value": -5.0})).unwrap();
        let now = app.clock_now();
        app.linked_echoes.record((kick, 1, "threshold".into()), -5.0, now);
        app.note_editor_gestures(vec![(kick, 1, ParamGesture { id: "threshold".into(), value: -5.0, before: None, held: false })]);
        frames(&mut app, 20);
        stop(&mut app);
        assert!(lane(&app, kick, THRESHOLD).unwrap().points.iter().all(|p| p.value != -5.0));
    }

    /// The wrap is seen in the same frame as the move: nothing of that hold is from the old round.
    #[test]
    fn a_knob_grabbed_as_the_loop_wraps_is_written_in_the_new_round() {
        let cases = ["touch", "latch"].into_iter().flat_map(|m| [(false, false), (false, true), (true, false), (true, true)].map(|c| (m, c)));
        for (mode, (ridden, held)) in cases {
            let (mut app, kick, sec) = playing(mode);
            stop(&mut app);
            app.run("options.loop_playback", json!({"value": true})).unwrap();
            app.run("edit.select", json!({"tracks": ["Kick"], "start": sec, "end": 2 * sec})).unwrap();
            app.run("transport.play", json!({})).unwrap();
            if ridden {
                frames(&mut app, 2);
                turn(&mut app, kick, -10.0, true);
                frames(&mut app, 1);
                turn(&mut app, kick, -10.0, false);
            }
            let rest = if ridden { 15 } else { 18 };
            frames(&mut app, rest);
            let before = app.engine.transport.position;
            app.handle_transport(0.15);
            let landed = app.engine.transport.position;
            assert!(landed < before, "wrapped");
            turn(&mut app, kick, -20.0, held);
            app.write_automation();
            assert_eq!(at(&app, kick, landed), -20.0, "{mode}, ridden {ridden}, held {held}");
            assert_eq!(at(&app, kick, landed - 1), OLD, "{mode}, ridden {ridden}, held {held}");
            stop(&mut app);
        }
    }

    /// The session moved off the linked value: a click back to it is a hand's.
    #[test]
    fn a_click_to_a_value_linked_before_is_a_hand() {
        let (mut app, kick, _) = playing("latch");
        let now = app.clock_now();
        app.linked_echoes.record((kick, 1, "threshold".into()), -5.0, now);
        app.run("mix.insert_param", json!({"track": kick.0, "slot": 1, "param": "threshold", "value": -8.0})).unwrap();
        turn(&mut app, kick, -5.0, false);
        frames(&mut app, 4);
        stop(&mut app);
        assert!(lane(&app, kick, THRESHOLD).unwrap().points.iter().any(|p| p.value == -5.0));
    }

    #[test]
    fn a_ride_starts_from_and_returns_to_what_the_plugin_had() {
        let (mut app, kick, sec) = playing("read");
        app.run("automation.clear", json!({"track": kick.0, "param": THRESHOLD})).unwrap();
        turn(&mut app, kick, -20.0, true);
        frames(&mut app, 2);
        turn(&mut app, kick, -20.0, false);
        frames(&mut app, 2);
        app.run("mix.insert_param", json!({"track": kick.0, "slot": 1, "param": "threshold", "value": -5.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "touch"})).unwrap();
        frames(&mut app, 2);
        turn(&mut app, kick, -30.0, true);
        frames(&mut app, 4);
        turn(&mut app, kick, -30.0, false);
        let released = app.engine.transport.position;
        frames(&mut app, 20);
        stop(&mut app);
        assert_eq!(at(&app, kick, sec), -5.0, "a move before a command counts no more");
        assert_eq!(at(&app, kick, released + sec / 2), -5.0);
    }

    #[test]
    fn a_click_keeps_the_value_the_session_does_not_know() {
        let (mut app, kick, _) = playing("latch");
        // A third-party plugin whose session entry stores nothing.
        let insert = app.engine.session_mut().track_mut(kick).unwrap().mixer.inserts[1].as_mut().unwrap();
        (insert.plugin, insert.params) = ("vst3:unknown".into(), Default::default());
        let lane = parse_auto_param(THRESHOLD).unwrap();
        app.touch((kick, THRESHOLD.into()), (1, &lane), (Some(0.25), 1.0), false, false);
        let touch = &app.touched_params[&(kick, THRESHOLD.to_string())];
        assert_eq!((touch.before, touch.value), (0.25, 1.0));
    }

    #[derive(Default)]
    struct Hand {
        open: bool,
        gestures: Vec<ParamGesture>,
    }

    /// A plugin editor that reports what the test puts in its `Hand`.
    struct Editor(Arc<Mutex<Hand>>);

    impl soundcraft_dsp::PluginEditor for Editor {
        fn open(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn close(&mut self) {}
        fn is_open(&self) -> bool {
            self.0.lock().unwrap().open
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            self.0.lock().unwrap().gestures.iter().map(|g| (g.id.clone(), g.value)).collect()
        }
        fn gestures(&mut self) -> Vec<ParamGesture> {
            self.0.lock().unwrap().gestures.clone()
        }
    }

    #[test]
    fn only_an_open_editor_can_hold_a_parameter() {
        let (mut app, kick, _) = playing("latch");
        let hand = Arc::new(Mutex::new(Hand {
            open: true,
            gestures: vec![ParamGesture { id: "threshold".into(), value: -20.0, before: None, held: true }],
        }));
        let player = soundcraft_playback::Player::new(Arc::new(app.engine.session().clone()));
        player.set_editor(kick, 1, Box::new(Editor(hand.clone())));
        app.player = Some(player);
        let poll = |app: &mut SoundApp| {
            app.editor_poll_due = true;
            app.apply_editor_edits();
            app.touched_params.get(&(kick, THRESHOLD.to_string())).map(|p| (p.held, p.value, p.before))
        };
        assert_eq!(poll(&mut app), Some((true, -20.0, OLD)), "held, with the value from before the move");
        hand.lock().unwrap().open = false;
        assert_eq!(poll(&mut app).map(|p| p.0), Some(false), "closed in the middle of a move");
    }

    /// Swapped with the plugin in front, a late plugin changes the delay before the slot, and one write may see both.
    #[test]
    fn swapped_inserts_keep_their_own_curves_when_the_delay_changes_too() {
        for mode in ["touch", "latch", "write"] {
            for (first, then) in [(0, 8), (8, 0), (4, 8), (8, 4)] {
                let (mut app, kick, sec) = playing(mode);
                let delay = |app: &mut SoundApp, d| {
                    app.meter_snapshot.tracks.entry(kick).or_default().late.inserts[1] = if d == 0 { 0 } else { sec / d };
                };
                for i in 1..160 {
                    app.run("automation.set_point", json!({"track": kick.0, "param": THRESHOLD, "at": i * sec / 10, "value": OLD})).unwrap();
                }
                app.run("mix.insert", json!({"track": kick.0, "slot": 0, "plugin": "compressor"})).unwrap();
                app.run("automation.set_point", json!({"track": kick.0, "param": "plugin:a:threshold", "at": 12 * sec, "value": -5.0})).unwrap();
                delay(&mut app, first);
                turn(&mut app, kick, -20.0, true);
                frames(&mut app, 20);
                // In two parts: `every_command_has_a_ui_path` takes a whole id in here for a way to reach the command.
                app.run(concat!("mix.", "insert_move"), json!({"track": kick.0, "from": 0, "to": 1})).unwrap();
                let own = lane(&app, kick, THRESHOLD);
                delay(&mut app, then);
                frames(&mut app, 4);
                stop(&mut app);
                assert_eq!(lane(&app, kick, THRESHOLD), own, "{mode}, {first} to {then}");
            }
        }
    }

    /// The delay grows by more than the ride has lasted: the old curve plays up to where the ride begins now.
    #[test]
    fn a_ride_moved_back_over_its_start_leaves_the_curve_before_it() {
        for mode in ["touch", "latch", "write"] {
            let (mut app, kick, sec) = playing(mode);
            let grabbed = app.engine.transport.position;
            turn(&mut app, kick, -20.0, true);
            frames(&mut app, 2);
            app.meter_snapshot.tracks.entry(kick).or_default().late.inserts[1] = sec / 4;
            frames(&mut app, 10);
            stop(&mut app);
            for before in [sec / 5, sec / 2, sec] {
                assert_eq!(at(&app, kick, grabbed - sec / 4 - before), OLD, "{mode}, {before}");
            }
        }
    }
}
