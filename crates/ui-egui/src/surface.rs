//! Control surfaces over Mackie Control (Setup › Control Surfaces): their faders, knobs and keys work the mixer and the
//! transport, and their motors, lamps and displays follow the session. Any key can run a command instead, so a unit with
//! only keys, or software that sends them, is a surface too.

pub(crate) mod window;

use crate::localization::text;
use crate::mix_window as mix;
use crate::{Gesture, SoundApp};
use orion_model::{AutomationMode, TrackId, TrackKind};
use orion_playback::mcu::{self, Event, Ring, STRIPS, key};
use orion_playback::midi::{MidiIn, input_ports};
use orion_playback::sync::{MidiOut, output_ports};
use orion_time::TimeFormat;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

/// How often the ports are looked at: a unit plugged in later, or one that went.
const LOOK_SECONDS: f64 = 3.0;
/// A fader without a touch sensor counts as let go this long after its last move.
const LET_GO_SECONDS: f64 = 0.4;
/// A phone says at least every second that a finger is still there; one that has gone lets go after this long.
const GONE_SECONDS: f64 = 3.0;
/// The displays show a value that was just changed for this long.
const SHOWN_SECONDS: f64 = 1.5;
/// Rewind and Fast Forward go on this often while held.
const REPEAT_SECONDS: f64 = 0.15;
const METER_SECONDS: f64 = 0.06;
const PARAMETER_SECONDS: f64 = 0.25;
/// What a unit may have sent since the last frame; older messages are lost when the app stands still for long.
const MOST_WAITING: usize = 4096;

/// One unit: where it is plugged in. The units' strips follow each other in the order of the list.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Unit {
    pub input: String,
    pub output: String,
    /// Eight strips only, without master fader and transport.
    pub extender: bool,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub units: Vec<Unit>,
    /// The commands the person gave to keys, by the keys' notes.
    pub keys: BTreeMap<u8, String>,
}

/// What the knobs work on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Knobs {
    #[default]
    Pan,
    Send(usize),
    /// The parameters of the selected track's plug-in in this slot, a page of them.
    Plugin(usize, usize),
}

/// What one fader or knob holds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    Volume(TrackId),
    Pan(TrackId, usize),
    Send(TrackId, usize),
    Param(TrackId, usize, &'static orion_dsp::ParamInfo),
}

#[derive(Debug, Clone, PartialEq)]
struct Held {
    target: Target,
    since: f64,
}

/// A unit in use.
#[derive(Default)]
struct Link {
    unit: Unit,
    input: Option<MidiIn>,
    output: Option<MidiOut>,
    heard: Arc<Mutex<Vec<Event>>>,
    trouble: Option<String>,
    /// Whether its faders say that they are touched.
    touches: bool,
    /// What it shows now, by what the message is about.
    told: BTreeMap<(u8, u8), Vec<u8>>,
    #[cfg(test)]
    sent: Vec<Vec<u8>>,
}

impl Link {
    fn new(unit: &Unit) -> Link {
        let mut link = Link::default();
        link.unit.clone_from(unit);
        link
    }

    fn send(&mut self, message: &[u8]) {
        #[cfg(test)]
        self.sent.push(message.to_vec());
        if let Some(out) = &mut self.output
            && let Err(why) = out.send(message)
        {
            // Unplugged. It is looked for again.
            self.trouble = Some(why);
            (self.output, self.input) = (None, None);
        }
    }

    /// Sends `message` unless `about` shows it already.
    fn tell(&mut self, about: (u8, u8), message: Vec<u8>) {
        if self.told.get(&about) != Some(&message) {
            self.send(&message);
            self.told.insert(about, message);
        }
    }

    fn open(&mut self, inputs: &[String], outputs: &[String], ctx: &egui::Context) {
        let there = |ports: &[String], port: &str| port.is_empty() || ports.iter().any(|p| p == port);
        if self.input.as_ref().is_some_and(|i| !there(inputs, i.port())) || self.output.as_ref().is_some_and(|o| !there(outputs, o.port())) {
            (self.input, self.output) = (None, None);
        }
        let mut trouble = None;
        if self.input.is_none() && !self.unit.input.is_empty() {
            let (heard, ctx) = (Arc::clone(&self.heard), ctx.clone());
            let opened = MidiIn::open(&self.unit.input, move |bytes| {
                let Some(event) = mcu::read(bytes) else { return };
                let mut waiting = heard.lock().unwrap_or_else(PoisonError::into_inner);
                if waiting.len() < MOST_WAITING {
                    waiting.push(event);
                }
                drop(waiting);
                ctx.request_repaint();
            });
            match opened {
                Ok(input) => self.input = Some(input),
                Err(why) => trouble = Some(why),
            }
        }
        if self.output.is_none() && !self.unit.output.is_empty() {
            match MidiOut::open(&self.unit.output) {
                Ok(output) => {
                    self.output = Some(output);
                    self.told.clear();
                }
                Err(why) => trouble = Some(why),
            }
        }
        self.trouble = trouble;
    }
}

impl Drop for Link {
    /// Leaves the unit dark.
    fn drop(&mut self) {
        let lamps: Vec<u8> = self.told.iter().filter(|((kind, _), m)| *kind == 0x90 && m.last() != Some(&0)).map(|((_, note), _)| *note).collect();
        for note in lamps {
            self.send(&mcu::lamp(note, false));
        }
        for strip in 0..STRIPS as u8 {
            self.send(&mcu::ring(strip, Ring::Dot, None));
            for lower in [false, true] {
                self.send(&mcu::text(self.unit.extender, strip, lower, ""));
            }
        }
    }
}

/// The surfaces as they are used now.
#[derive(Default)]
pub(crate) struct Surface {
    pub(crate) open: bool,
    pub(crate) view: window::View,
    links: Vec<Link>,
    looked_at: Option<f64>,
    /// The first track on the first strip.
    bank: usize,
    pub(crate) knobs: Knobs,
    flip: bool,
    shift: bool,
    zoom: bool,
    fine_wheel: bool,
    /// The faders in hand, by unit and number.
    held: BTreeMap<(usize, u8), Held>,
    /// The controls in hand on phones, by phone and finger.
    remote: BTreeMap<(usize, u8), Held>,
    /// The values just changed, until when the displays show them.
    shown: Vec<(Target, f64)>,
    /// The key held that goes on, and when next.
    repeats: Option<(u8, f64)>,
    metered_at: f64,
    /// The page of parameters on the knobs, with their values as text.
    parameters: (f64, Vec<(&'static orion_dsp::ParamInfo, f32, String)>),
}

impl Surface {
    /// Whether a fader is in hand: the undo step stays open and automation is written, as with the mouse.
    pub(crate) fn holds(&self) -> bool {
        !self.held.is_empty() || !self.remote.is_empty()
    }

    fn in_hand(&self) -> impl Iterator<Item = &Held> {
        self.held.values().chain(self.remote.values())
    }

    /// Whether `track`'s volume fader is in hand.
    pub(crate) fn holds_volume(&self, track: TrackId) -> bool {
        self.in_hand().any(|h| h.target == Target::Volume(track))
    }

    pub(crate) fn holds_send(&self, track: TrackId, slot: usize) -> bool {
        self.in_hand().any(|h| h.target == Target::Send(track, slot))
    }
}

/// The tracks the strips go through: those of the Mix window, without the Master, which has a fader of its own.
fn strips(app: &SoundApp) -> Vec<TrackId> {
    let s = app.engine.session();
    let own_master = app.surface.links.iter().any(|l| !l.unit.extender);
    let master = |t: &TrackId| s.track(*t).is_some_and(|t| t.kind == TrackKind::Master);
    mix::shown_tracks(app).into_iter().filter(|t| !(own_master && master(t))).collect()
}

fn master(app: &SoundApp) -> Option<TrackId> {
    app.engine.session().tracks.iter().find(|t| t.kind == TrackKind::Master).map(|t| t.id)
}

fn selected(app: &SoundApp) -> Option<TrackId> {
    app.engine.session().edit.selected_tracks.first().copied()
}

/// The strip's place among all of them.
fn place(unit: usize, strip: u8) -> usize {
    unit * STRIPS + usize::from(strip)
}

fn strip_track(app: &SoundApp, unit: usize, strip: u8) -> Option<TrackId> {
    strips(app).get(app.surface.bank + place(unit, strip)).copied()
}

/// What the knobs of `track`'s strip work on, `right` for the second side of a stereo pan.
fn knob_target(app: &SoundApp, unit: usize, strip: u8, right: bool) -> Option<Target> {
    if let Knobs::Plugin(slot, _) = app.surface.knobs {
        let (info, ..) = app.surface.parameters.1.get(place(unit, strip))?;
        return Some(Target::Param(selected(app)?, slot, info));
    }
    let id = strip_track(app, unit, strip)?;
    let mixer = &app.engine.session().track(id)?.mixer;
    match app.surface.knobs {
        Knobs::Send(slot) => mixer.sends.get(slot)?.as_ref().map(|_| Target::Send(id, slot)),
        _ if mixer.pan.is_empty() => None,
        _ => Some(Target::Pan(id, usize::from(right && mixer.pan.len() > 1))),
    }
}

fn targets(app: &SoundApp, unit: usize, strip: u8) -> (Option<Target>, Option<Target>) {
    let volume = strip_track(app, unit, strip).map(Target::Volume);
    let knob = knob_target(app, unit, strip, app.surface.shift);
    if app.surface.flip { (knob, volume) } else { (volume, knob) }
}

/// The level of a send as it is heard: its curve's while that plays and nobody rides it.
fn send_level(app: &SoundApp, id: TrackId, slot: usize) -> Option<f32> {
    let track = app.engine.session().track(id)?;
    let stored = track.mixer.sends.get(slot)?.as_ref()?.level_db;
    if !app.is_playing() || app.touched_sends.contains(&(id, slot)) || app.surface.holds_send(id, slot) && app.gesture.is_some() {
        return Some(stored);
    }
    let lane = track.lane(&orion_model::AutoParam::SendLevel(slot.try_into().ok()?)).filter(|l| !l.points.is_empty());
    Some(lane.map_or(stored, |l| l.value_at(app.position(), stored)))
}

/// Where `target` stands, 0..=1 of a fader's way, and its value in words.
pub(crate) fn read(app: &SoundApp, target: &Target) -> Option<(f32, String)> {
    let s = app.engine.session();
    let levels = |db: f32| (mcu::way(db), crate::widgets::db_text(db));
    Some(match target {
        Target::Volume(id) => levels(mix::mixer_display_volume_db(app, s.track(*id)?, *id)),
        Target::Send(id, slot) => levels(send_level(app, *id, *slot)?),
        Target::Pan(id, side) => {
            let pan = *s.track(*id)?.mixer.pan.get(*side)?;
            ((pan + 1.0) / 2.0, crate::widgets::pan_text(pan))
        }
        Target::Param(_, _, info) => {
            let (_, value, words) = app.surface.parameters.1.iter().find(|(i, ..)| i.id == info.id)?;
            (info.to_normalized(*value), words.clone())
        }
    })
}

/// Puts `target` at `way` of a fader's run.
fn put(app: &mut SoundApp, target: &Target, way: f32) {
    match target {
        Target::Volume(id) => {
            let Some(track) = app.engine.session().track(*id) else { return };
            let start = mix::mixer_display_volume_db(app, track, *id);
            mix::move_track_fader(app, *id, start, mcu::level(way));
        }
        Target::Send(id, slot) => mix::move_send_fader(app, *id, *slot, mcu::level(way)),
        Target::Pan(id, side) => set_pan(app, *id, *side, way * 2.0 - 1.0),
        Target::Param(id, slot, info) => set_param(app, *id, *slot, info, info.from_normalized(way)),
    }
    show_value(app, target);
}

fn set_pan(app: &mut SoundApp, id: TrackId, side: usize, pan: f32) {
    let set = json!({"track": id.0, "pan": pan.clamp(-1.0, 1.0), "index": side});
    let _ = app.engine.execute_merged("mix.pan", &set, &format!("pan:{}:{side}", id.0));
}

fn set_param(app: &mut SoundApp, id: TrackId, slot: usize, info: &'static orion_dsp::ParamInfo, value: f32) {
    let value = info.clamp(value);
    if slot == orion_mix::INSTRUMENT_SLOT {
        let set = json!({"track": id.0, "slot": "instrument", "param": info.id, "value": value});
        let _ = app.engine.execute_merged("mix.insert_param", &set, &format!("instrument_param:{}:{}", id.0, info.id));
    } else {
        app.edit_insert_param(id, slot, info.id, value, &format!("insert_param:{}:{slot}:{}", id.0, info.id), true);
    }
    if let Some(p) = app.surface.parameters.1.iter_mut().find(|p| p.0.id == info.id) {
        (p.1, p.2) = (value, info.format(value));
    }
    // Its own text comes from the plug-in soon.
    app.surface.parameters.0 = app.uptime;
}

/// A knob turned by `steps`.
fn turn(app: &mut SoundApp, target: &Target, steps: i32) {
    let Some((way, _)) = read(app, target) else { return };
    let steps = steps as f32;
    match target {
        // Half a dB a step, from silence straight to where the scale begins to count.
        Target::Volume(_) | Target::Send(..) => {
            let db = mcu::level(way);
            let db = if db <= -60.0 && steps > 0.0 { -60.0 + steps * 0.5 } else { db + steps * if db < -40.0 { 2.0 } else { 0.5 } };
            let db = db.clamp(-144.0, 10.0);
            match target {
                Target::Volume(id) => mix::commit_volume(app, *id, db),
                Target::Send(id, slot) => mix::set_send_level(app, *id, *slot, db),
                _ => {}
            }
        }
        Target::Pan(id, side) => set_pan(app, *id, *side, way * 2.0 - 1.0 + steps * 0.02),
        Target::Param(id, slot, info) => {
            use orion_dsp::Unit as U;
            let value = if matches!(info.unit, U::Toggle | U::Choice) {
                info.from_normalized(way) + steps.signum()
            } else {
                info.from_normalized(way + steps * 0.01)
            };
            set_param(app, *id, *slot, info, value);
        }
    }
    show_value(app, target);
}

/// Back to where it is without anyone having touched it.
pub(crate) fn reset(app: &mut SoundApp, target: &Target) {
    match target {
        Target::Volume(id) => mix::commit_volume(app, *id, 0.0),
        Target::Send(id, slot) => mix::set_send_level(app, *id, *slot, 0.0),
        Target::Pan(id, side) => {
            let stereo = app.engine.session().track(*id).is_some_and(|t| t.mixer.pan.len() > 1);
            set_pan(app, *id, *side, if !stereo { 0.0 } else { *side as f32 * 2.0 - 1.0 });
        }
        Target::Param(id, slot, info) => set_param(app, *id, *slot, info, info.default),
    }
    show_value(app, target);
}

fn show_value(app: &mut SoundApp, target: &Target) {
    let until = app.uptime + SHOWN_SECONDS;
    app.surface.shown.retain(|(t, _)| t != target);
    app.surface.shown.push((target.clone(), until));
}

/// Gets the page of parameters on the knobs, a few times a second: a plug-in's own window changes them too.
fn read_parameters(app: &mut SoundApp) {
    let Knobs::Plugin(slot, page) = app.surface.knobs else { return };
    if app.uptime - app.surface.parameters.0 < PARAMETER_SECONDS && !app.surface.parameters.1.is_empty() {
        return;
    }
    let count = app.surface.links.len() * STRIPS;
    let asked_slot = if slot == orion_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(slot) };
    let found = selected(app).and_then(|t| {
        let asked = json!({"track": t.0, "slot": asked_slot, "offset": page * count, "limit": count.max(1), "probe": true});
        app.engine.execute("mix.plugin_params", &asked).ok()
    });
    let Some(found) = found else {
        // Another track without a plug-in there, or it was taken out.
        app.surface.parameters = (app.uptime, Vec::new());
        return;
    };
    let info = found["plugin"].as_str().and_then(mix::plugin_info);
    let list = found["params"].as_array().map(Vec::as_slice).unwrap_or_default();
    let page = list.iter().filter_map(|p| {
        let info = info?.params.iter().find(|i| Some(i.id) == p["id"].as_str())?;
        let value = p["value"].as_f64().map_or(info.default, |v| v as f32);
        Some((info, value, p["display"].as_str().map_or_else(|| info.format(value), str::to_owned)))
    });
    app.surface.parameters = (app.uptime, page.collect());
}

/// The next plug-in of the selected track after the one on the knobs, or its instrument.
fn next_plugin(app: &mut SoundApp, instrument: bool, equalizer: bool) {
    let Some(track) = selected(app).and_then(|t| app.engine.session().track(t)) else {
        app.ui.say(text("Select a track first.").to_owned());
        return;
    };
    let after = if let Knobs::Plugin(slot, _) = app.surface.knobs { slot + 1 } else { 0 };
    let slot = if instrument {
        track.instrument.as_ref().map(|_| orion_mix::INSTRUMENT_SLOT)
    } else {
        let fits = |i: &orion_model::Insert| !equalizer || mix::plugin_info(&i.plugin).is_some_and(|p| p.category == orion_dsp::Category::Eq);
        let used: Vec<usize> = track.mixer.inserts.iter().enumerate().filter(|(_, i)| i.as_ref().is_some_and(fits)).map(|(i, _)| i).collect();
        used.iter().find(|s| **s >= after).or(used.first()).copied()
    };
    match slot {
        Some(slot) => {
            app.surface.knobs = Knobs::Plugin(slot, 0);
            app.surface.parameters = Default::default();
        }
        None => app.ui.say(text("The selected track has no such plugin.").to_owned()),
    }
}

/// The next send slot that a track in the mixer uses.
fn next_send(app: &mut SoundApp) {
    let after = if let Knobs::Send(slot) = app.surface.knobs { slot + 1 } else { 0 };
    let used = |slot: &usize| app.engine.session().tracks.iter().any(|t| t.mixer.sends.get(*slot).is_some_and(Option::is_some));
    let most = orion_model::SEND_SLOTS;
    app.surface.knobs = Knobs::Send((after..most).chain(0..after.min(most)).find(used).unwrap_or(0));
}

/// Moves the strips over the tracks.
fn bank(app: &mut SoundApp, by: isize) {
    let (count, wide) = (strips(app).len(), (app.surface.links.len() * STRIPS).max(1));
    app.surface.bank = app.surface.bank.saturating_add_signed(by).min(count.saturating_sub(1).max(count.saturating_sub(wide)));
    if count <= wide {
        app.surface.bank = 0;
    }
}

/// Channel left and right: a page of parameters, or a track.
fn channel(app: &mut SoundApp, by: isize) {
    if let Knobs::Plugin(slot, page) = app.surface.knobs {
        let full = app.surface.parameters.1.len() == app.surface.links.len() * STRIPS;
        if by < 0 || full {
            app.surface.knobs = Knobs::Plugin(slot, page.saturating_add_signed(by));
            app.surface.parameters = Default::default();
        }
    } else {
        bank(app, by);
    }
}

/// Selects the track before or after the selected one, and brings it onto the strips.
fn step_track(app: &mut SoundApp, by: isize) {
    let all = strips(app);
    let now = selected(app).and_then(|t| all.iter().position(|a| *a == t));
    let to = now.map_or(0, |n| n.saturating_add_signed(by).min(all.len().saturating_sub(1)));
    let Some(id) = all.get(to).copied() else { return };
    mix::fader_select::click(app, id, egui::Modifiers::NONE);
    let wide = (app.surface.links.len() * STRIPS).max(1);
    if to < app.surface.bank {
        app.surface.bank = to;
    } else if to >= app.surface.bank + wide {
        app.surface.bank = to + 1 - wide;
    }
}

fn automation_key(note: u8) -> Option<(&'static str, AutomationMode)> {
    Some(match note {
        key::READ => ("read", AutomationMode::Read),
        key::WRITE => ("write", AutomationMode::Write),
        key::TRIM => ("trim", AutomationMode::Trim),
        key::TOUCH => ("touch", AutomationMode::Touch),
        key::LATCH => ("latch", AutomationMode::Latch),
        _ => return None,
    })
}

/// The command a key runs that the person gave no other: Shift is held for some.
fn own_command(note: u8, shift: bool) -> Option<&'static str> {
    Some(match note {
        key::PLAY => "transport.play",
        key::STOP => "transport.stop",
        key::RECORD => "transport.record",
        key::REWIND if shift => "transport.rtz",
        key::REWIND => "transport.rewind",
        key::FORWARD if shift => "transport.go_to_end",
        key::FORWARD => "transport.fast_forward",
        key::CYCLE => "options.loop_playback",
        key::CLICK => "options.click",
        key::MARKER => "markers.add",
        key::CLEAR_SOLO if shift => "mix.clear_mutes",
        key::CLEAR_SOLO => "mix.clear_solos",
        key::SAVE => "file.save",
        key::UNDO if shift => "edit.redo",
        key::UNDO => "edit.undo",
        key::F1 => "window.mix",
        _ => return None,
    })
}

fn command(app: &mut SoundApp, id: &str) {
    if id == "markers.add" {
        // Straight away, also while playing, without the dialog the shortcut opens.
        let _ = app.run(id, json!({}));
    } else {
        crate::shortcuts::run_shortcut(app, id);
    }
}

/// A key of the unit's own, not of a strip. False when nothing is behind it.
fn global_key(app: &mut SoundApp, note: u8) -> bool {
    match note {
        key::BANK_LEFT => bank(app, -((app.surface.links.len() * STRIPS) as isize)),
        key::BANK_RIGHT => bank(app, (app.surface.links.len() * STRIPS) as isize),
        key::CHANNEL_LEFT => channel(app, -1),
        key::CHANNEL_RIGHT => channel(app, 1),
        key::FLIP => app.surface.flip = !app.surface.flip,
        key::PAN => app.surface.knobs = Knobs::Pan,
        key::SEND => next_send(app),
        key::PLUGIN => next_plugin(app, false, false),
        key::EQ => next_plugin(app, false, true),
        key::INSTRUMENT => next_plugin(app, true, false),
        key::ZOOM => app.surface.zoom = !app.surface.zoom,
        key::SCRUB => app.surface.fine_wheel = !app.surface.fine_wheel,
        key::UP if app.surface.zoom => command(app, "track.height_up"),
        key::DOWN if app.surface.zoom => command(app, "track.height_down"),
        key::LEFT if app.surface.zoom => command(app, "view.zoom_out"),
        key::RIGHT if app.surface.zoom => command(app, "view.zoom_in"),
        key::UP => step_track(app, -1),
        key::DOWN => step_track(app, 1),
        key::LEFT => command(app, "markers.previous"),
        key::RIGHT => command(app, "markers.next"),
        key::TIME => {
            let bars = app.engine.session().edit.main_counter == TimeFormat::BarsBeats;
            let format = if bars { TimeFormat::Timecode } else { TimeFormat::BarsBeats };
            let _ = app.run("view.main_counter", json!({"format": format.id()}));
        }
        _ => {
            if let Some((mode, _)) = automation_key(note) {
                let _ = app.run("mix.automation_mode", json!({"mode": mode}));
            } else if let Some(id) = own_command(note, app.surface.shift) {
                command(app, id);
            } else {
                return false;
            }
        }
    }
    true
}

/// One of the four keys, or the knob's own, of a strip.
fn strip_key(app: &mut SoundApp, unit: usize, note: u8) {
    let strip = note & 7;
    if note >= key::KNOB {
        if let (_, Some(target)) = targets(app, unit, strip) {
            reset(app, &target);
        }
        return;
    }
    let Some(id) = strip_track(app, unit, strip) else { return };
    let Some(mixer) = app.engine.session().track(id).map(|t| &t.mixer) else { return };
    let (what, on) = match note & !7 {
        key::RECORD_ARM => ("mix.record_arm", mixer.record_arm),
        key::SOLO => ("mix.solo", mixer.solo),
        key::MUTE => ("mix.mute", mixer.mute),
        _ => {
            let with = if app.surface.shift { egui::Modifiers::COMMAND } else { egui::Modifiers::NONE };
            mix::fader_select::click(app, id, with);
            return;
        }
    };
    let _ = app.run(what, json!({"tracks": [id.0], "value": !on}));
}

fn press(app: &mut SoundApp, unit: usize, note: u8) {
    if app.surface.view.learn(note) {
        return;
    }
    if let Some(id) = app.ui.surfaces.keys.get(&note).cloned() {
        command(app, &id);
    } else if note < key::KNOB + 8 {
        strip_key(app, unit, note);
    } else if note == key::SHIFT {
        app.surface.shift = true;
    } else if global_key(app, note) && matches!(note, key::REWIND | key::FORWARD) && !app.surface.shift {
        app.surface.repeats = Some((note, app.uptime + 0.5));
    }
}

fn release(app: &mut SoundApp, note: u8) {
    if note == key::SHIFT {
        app.surface.shift = false;
    }
    if app.surface.repeats.is_some_and(|(n, _)| n == note) {
        app.surface.repeats = None;
    }
}

fn fader_target(app: &SoundApp, unit: usize, strip: u8) -> Option<Target> {
    if strip == mcu::MASTER { master(app).map(Target::Volume) } else { targets(app, unit, strip).0 }
}

fn touch(app: &mut SoundApp, unit: usize, strip: u8, on: bool) {
    if let Some(link) = app.surface.links.get_mut(unit) {
        link.touches = true;
        // The motor goes to where the app has it, also when that is where it was sent last.
        link.told.remove(&(0xE0, strip));
    }
    if !on {
        app.surface.held.remove(&(unit, strip));
        return;
    }
    let Some(target) = fader_target(app, unit, strip) else { return };
    app.surface.held.insert((unit, strip), Held { target: target.clone(), since: app.uptime });
    taken(app, &target);
}

/// `target` was just taken in hand.
fn taken(app: &mut SoundApp, target: &Target) {
    app.hold_merge();
    // Touch and Latch write from the moment the finger is on it, at the level that is heard.
    if app.is_playing() && matches!(target, Target::Volume(_) | Target::Send(..)) {
        let writes = |t: &TrackId| {
            use AutomationMode as M;
            app.engine.session().track(*t).is_some_and(|t| matches!(t.mixer.automation_mode, M::Touch | M::Latch | M::TouchLatch))
        };
        let (Target::Volume(id) | Target::Send(id, _)) = target else { return };
        if writes(id)
            && let Some((way, _)) = read(app, target)
        {
            put(app, target, way);
        }
    }
}

/// A finger on a phone takes a control. Another phone or finger may have it too: the last move counts.
pub(crate) fn take_remote(app: &mut SoundApp, by: (usize, u8), target: Target) {
    if read(app, &target).is_none() {
        return;
    }
    app.surface.remote.insert(by, Held { target: target.clone(), since: app.uptime });
    taken(app, &target);
}

pub(crate) fn move_remote(app: &mut SoundApp, by: (usize, u8), way: Option<f32>) {
    let now = app.uptime;
    let Some(held) = app.surface.remote.get_mut(&by) else { return };
    held.since = now;
    let target = held.target.clone();
    if let Some(way) = way {
        put(app, &target, way);
    }
}

pub(crate) fn drop_remote(app: &mut SoundApp, by: (usize, u8)) {
    app.surface.remote.remove(&by);
}

fn fader(app: &mut SoundApp, unit: usize, strip: u8, way: f32) {
    let touches = app.surface.links.get(unit).is_some_and(|l| l.touches);
    let now = app.uptime;
    if let Some(held) = app.surface.held.get_mut(&(unit, strip)) {
        held.since = now;
    } else if touches {
        // The motor, or a last word after the finger left.
        return;
    } else if let Some(target) = fader_target(app, unit, strip) {
        app.surface.held.insert((unit, strip), Held { target, since: now });
        app.hold_merge();
    }
    if let Some(target) = app.surface.held.get(&(unit, strip)).map(|h| h.target.clone()) {
        put(app, &target, way);
    }
}

fn wheel(app: &mut SoundApp, steps: i32) {
    if app.engine.transport.recording {
        return;
    }
    let seconds = if app.surface.fine_wheel || app.surface.shift { 0.01 } else { 0.1 };
    let by = app.engine.session().sample_rate.samples(seconds).saturating_mul(i64::from(steps));
    let at = app.engine.transport.position.saturating_add(by).max(0);
    let _ = app.run("transport.locate", json!({"at": at}));
}

fn handle(app: &mut SoundApp, unit: usize, event: Event) {
    match event {
        Event::Fader(strip, way) => fader(app, unit, strip, way),
        Event::Touch(strip, on) => touch(app, unit, strip, on),
        Event::Knob(strip, steps) => {
            if let (_, Some(target)) = targets(app, unit, strip) {
                turn(app, &target, steps);
            }
        }
        Event::Jog(steps) => wheel(app, steps),
        Event::Key(note, true) => press(app, unit, note),
        Event::Key(note, false) => release(app, note),
    }
}

/// Where a run of moves of the same control ended: a fader sends hundreds a second.
fn settled(events: Vec<Event>) -> Vec<Event> {
    let mut out: Vec<Event> = Vec::with_capacity(events.len());
    for event in events {
        match (out.last_mut(), event) {
            (Some(Event::Fader(a, at)), Event::Fader(b, to)) if *a == b => *at = to,
            (Some(Event::Knob(a, by)), Event::Knob(b, more)) if *a == b => *by += more,
            (Some(Event::Jog(by)), Event::Jog(more)) => *by += more,
            _ => out.push(event),
        }
    }
    out
}

/// Opens and closes the units as the settings and the ports say.
fn follow_ports(app: &mut SoundApp, ctx: &egui::Context) {
    let units = &app.ui.surfaces.units;
    let same = app.surface.links.iter().map(|l| &l.unit).eq(units);
    if !same {
        app.surface.held.clear();
        app.surface.links = units.iter().map(Link::new).collect();
        app.surface.looked_at = None;
    }
    let taken: Vec<String> = units.iter().map(|u| u.input.clone()).filter(|p| !p.is_empty()).collect();
    if let Some(midi) = &mut app.midi_inputs {
        midi.reserve(taken);
    }
    if app.surface.links.is_empty() {
        return;
    }
    if app.surface.looked_at.is_none_or(|at| app.uptime - at >= LOOK_SECONDS) {
        app.surface.looked_at = Some(app.uptime);
        if app.player.is_some() {
            let (inputs, outputs) = (input_ports().unwrap_or_default(), output_ports().unwrap_or_default());
            app.surface.links.iter_mut().for_each(|l| l.open(&inputs, &outputs, ctx));
        }
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(LOOK_SECONDS));
}

/// What a finger on a fader means for the rest of the app: the gesture of the fader moved last, as with the mouse.
fn hold(app: &mut SoundApp, ctx: &egui::Context) {
    let now = app.uptime;
    let links = &app.surface.links;
    app.surface.held.retain(|(unit, _), h| links.get(*unit).is_some_and(|l| l.touches || now - h.since < LET_GO_SECONDS));
    app.surface.remote.retain(|_, h| now - h.since < GONE_SECONDS);
    if !app.surface.holds() {
        return;
    }
    app.pointer_down = true;
    let of = |g: &Option<Gesture>, h: &Held| match (g, &h.target) {
        (Some(Gesture::Fader { track, .. }), Target::Volume(t)) => track == t,
        (Some(Gesture::SendFader { track, slot }), Target::Send(t, s)) => track == t && slot == s,
        _ => false,
    };
    // One let go while others are still in hand no longer leads.
    if matches!(app.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. })) && !app.surface.in_hand().any(|h| of(&app.gesture, h)) {
        app.gesture = None;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(LET_GO_SECONDS / 2.0));
}

/// Follows the surfaces, once a frame, before the app looks at gestures.
pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    if app.ui.surfaces.units.is_empty() && app.surface.links.is_empty() {
        if app.surface.holds() {
            hold(app, ctx);
        }
        return;
    }
    follow_ports(app, ctx);
    for unit in 0..app.surface.links.len() {
        let Some(link) = app.surface.links.get(unit) else { break };
        let events = std::mem::take(&mut *link.heard.lock().unwrap_or_else(PoisonError::into_inner));
        for event in settled(events) {
            handle(app, unit, event);
        }
    }
    if let Some((note, at)) = app.surface.repeats {
        if app.uptime >= at {
            app.surface.repeats = Some((note, app.uptime + REPEAT_SECONDS));
            global_key(app, note);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(REPEAT_SECONDS));
    }
    hold(app, ctx);
}

/// A name in the six letters of a strip, with the number at its end.
fn short(name: &str) -> String {
    const ROOM: usize = 6;
    let packed: Vec<char> = name.chars().filter(|c| !c.is_whitespace()).collect();
    if name.chars().count() <= ROOM {
        return name.to_owned();
    }
    let digits = packed.iter().rev().take_while(|c| c.is_ascii_digit()).count().min(3);
    let words = packed.len() - digits;
    packed.iter().take(words.min(ROOM - digits)).chain(packed.iter().skip(words)).collect()
}

/// What a unit is to show, by what each message is about.
type Shown = Vec<((u8, u8), Vec<u8>)>;

fn strip_picture(app: &SoundApp, unit: usize, strip: u8, extender: bool, out: &mut Shown) {
    let id = strip_track(app, unit, strip);
    let track = id.and_then(|t| app.engine.session().track(t));
    let lamp = |k: u8, on: bool| ((0x90, k + strip), mcu::lamp(k + strip, on));
    let chosen = id.is_some_and(|t| app.engine.session().edit.selected_tracks.contains(&t));
    out.extend([
        lamp(key::RECORD_ARM, track.is_some_and(|t| t.mixer.record_arm)),
        lamp(key::SOLO, track.is_some_and(|t| t.mixer.solo)),
        lamp(key::MUTE, track.is_some_and(|t| t.mixer.mute)),
        lamp(key::SELECT, chosen),
    ]);
    let (fader, knob) = targets(app, unit, strip);
    let held = app.surface.held.contains_key(&(unit, strip));
    let at = fader.as_ref().and_then(|t| read(app, t));
    if !held {
        out.push(((0xE0, strip), mcu::fader(strip, at.as_ref().map_or(0.0, |a| a.0))));
    }
    let turned = knob.as_ref().and_then(|t| read(app, t));
    let look = if matches!(knob, Some(Target::Pan(..))) { Ring::Dot } else { Ring::Fill };
    out.push(((0xB0, 0x30 + strip), mcu::ring(strip, look, turned.as_ref().map(|t| t.0))));
    // Over the knob: the parameter on it, or the track. Below: the value just changed, or the knob's.
    let name = match &knob {
        Some(Target::Param(_, _, info)) => short(info.name),
        _ if matches!(app.surface.knobs, Knobs::Plugin(..)) && !app.surface.flip => String::new(),
        _ => track.map(|t| short(&t.name)).unwrap_or_default(),
    };
    let fresh = fader.is_some_and(|t| app.surface.shown.iter().any(|(s, _)| *s == t));
    let value = if held || fresh { at } else { turned };
    out.push(((0xF0, strip), mcu::text(extender, strip, false, &name)));
    out.push(((0xF0, strip + 8), mcu::text(extender, strip, true, &value.map(|v| v.1.replace(' ', "")).unwrap_or_default())));
}

fn global_picture(app: &SoundApp, out: &mut Shown) {
    let s = app.engine.session();
    let transport = &app.engine.transport;
    let mode = selected(app).and_then(|t| s.track(t)).map(|t| t.mixer.automation_mode);
    let surface = &app.surface;
    let bars = s.edit.main_counter == TimeFormat::BarsBeats;
    let solo = s.tracks.iter().any(|t| t.mixer.solo);
    let mut lamps = vec![
        (key::PLAY, app.is_playing()),
        (key::STOP, !app.is_playing()),
        (key::RECORD, transport.recording),
        (key::CYCLE, s.edit.loop_playback),
        (key::CLICK, s.edit.click),
        (key::CLEAR_SOLO, solo),
        (key::ANY_SOLO_LAMP, solo),
        (key::FLIP, surface.flip),
        (key::ZOOM, surface.zoom),
        (key::SCRUB, surface.fine_wheel),
        (key::PAN, surface.knobs == Knobs::Pan),
        (key::SEND, matches!(surface.knobs, Knobs::Send(_))),
        (key::PLUGIN, matches!(surface.knobs, Knobs::Plugin(..))),
        (key::SAVE, app.engine.is_dirty()),
        (key::TIMECODE_LAMP, !bars),
        (key::BEATS_LAMP, bars),
    ];
    lamps.extend((key::READ..=key::LATCH).filter_map(|k| Some((k, Some(automation_key(k)?.1) == mode))));
    out.extend(lamps.into_iter().map(|(k, on)| ((0x90, k), mcu::lamp(k, on))));
    let words = s.format_position(app.position(), s.edit.main_counter);
    out.extend((0x40..).zip(mcu::time(&words)).map(|(at, m)| ((0xB0, at), m)));
    if !surface.held.keys().any(|(_, strip)| *strip == mcu::MASTER) {
        let way = master(app).and_then(|t| read(app, &Target::Volume(t))).map_or(0.0, |r| r.0);
        out.push(((0xE0, mcu::MASTER), mcu::fader(mcu::MASTER, way)));
    }
}

fn colors(app: &SoundApp, unit: usize) -> [Option<[u8; 3]>; STRIPS] {
    std::array::from_fn(|strip| strip_track(app, unit, strip as u8).and_then(|t| app.engine.session().track(t)).map(|t| t.color))
}

/// Moves the motors and lights the lamps, once a frame, after the app is where it will be.
pub(crate) fn show(app: &mut SoundApp) {
    if app.surface.links.is_empty() {
        return;
    }
    // Tracks may have gone.
    bank(app, 0);
    read_parameters(app);
    let now = app.uptime;
    app.surface.shown.retain(|(_, until)| *until > now);
    let meters = now - app.surface.metered_at >= METER_SECONDS;
    if meters {
        app.surface.metered_at = now;
    }
    for unit in 0..app.surface.links.len() {
        let Some(link) = app.surface.links.get(unit) else { break };
        let (extender, colorful) = (link.unit.extender, link.unit.output.to_lowercase().replace('-', "").contains("xtouch"));
        #[cfg(not(test))]
        if link.output.is_none() {
            continue;
        }
        let mut out = Shown::new();
        for strip in 0..STRIPS as u8 {
            strip_picture(app, unit, strip, extender, &mut out);
        }
        if !extender {
            global_picture(app, &mut out);
        }
        if colorful {
            out.push(((0xF0, 0x72), mcu::colors(extender, colors(app, unit))));
        }
        let peaks: Vec<Vec<u8>> = (0..STRIPS as u8)
            .filter(|_| meters)
            .filter_map(|strip| {
                let level = app.meters.get(&strip_track(app, unit, strip)?)?.level;
                let db = 20.0 * level.into_iter().fold(0.0f32, f32::max).max(1e-6).log10();
                (db > -60.0).then(|| mcu::meter(strip, db))
            })
            .collect();
        let Some(link) = app.surface.links.get_mut(unit) else { break };
        out.into_iter().for_each(|(about, message)| link.tell(about, message));
        // They fall by themselves, so each is sent again.
        peaks.iter().for_each(|m| link.send(m));
    }
}

/// The names a port of a surface has, and whether it is an extender. Only the first of a unit's ports carries its strips.
fn known(port: &str) -> Option<bool> {
    let p = port.to_lowercase();
    // The second port of a unit is its MIDI socket.
    if p.starts_with("midiin2") || p.starts_with("midiout2") || p.ends_with("ext") && !p.contains("-ext") {
        return None;
    }
    if p.contains("v-midi") {
        // The first bank of the first layer.
        return p.split("port").nth(1).is_none_or(|n| n.trim().split(|c: char| !c.is_ascii_digit()).next() == Some("1")).then_some(false);
    }
    let surface = ["x-touch", "xtouch", "mackie", "mcu", "platform m", "faderport", "qcon", "icon p1", "universal control"];
    surface.iter().any(|s| p.contains(s)).then(|| p.contains("-ext") || p.contains(" xt") || p.contains("extender") || p.contains("platform x"))
}

/// The surfaces among the ports that `units` doesn't have yet.
fn found(units: &[Unit], inputs: &[String], outputs: &[String]) -> Vec<Unit> {
    let mut free: Vec<&String> = outputs.iter().filter(|o| known(o).is_some() && !units.iter().any(|u| u.output == **o)).collect();
    let mut new = Vec::new();
    for input in inputs.iter().filter(|i| !units.iter().any(|u| u.input == **i)) {
        let Some(extender) = known(input) else { continue };
        // Its output has the same name, or is the next of its kind where the system names them apart.
        let Some(at) = free.iter().position(|o| *o == input).or_else(|| free.iter().position(|o| known(o) == Some(extender))) else { continue };
        new.push(Unit { input: input.clone(), output: free.remove(at).clone(), extender });
    }
    new.sort_by_key(|u| u.extender);
    new
}

/// Adds the surfaces that are plugged in, and says what was found.
pub(crate) fn detect(app: &mut SoundApp) -> usize {
    app.surface.view.look();
    let new = found(&app.ui.surfaces.units, &app.surface.view.inputs, &app.surface.view.outputs);
    let count = new.len();
    app.ui.surfaces.units.extend(new);
    count
}

/// `ui.control_surfaces`: `{units?: [{input, output, extender?}], keys?: {note: command}, detect?: bool}` → the settings, and
/// what is wrong with each unit.
pub(crate) fn run(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let mut settings = app.ui.surfaces.clone();
    if let Some(units) = p.get("units") {
        settings.units = serde_json::from_value(units.clone()).map_err(|e| e.to_string())?;
    }
    if let Some(keys) = p.get("keys") {
        settings.keys = serde_json::from_value(keys.clone()).map_err(|e| e.to_string())?;
        if let Some(id) = settings.keys.values().find(|id| !crate::keymap::commands().any(|c| c.0 == id.as_str())) {
            return Err(format!("no command {id}"));
        }
    }
    app.ui.surfaces = settings;
    if p.get("detect").and_then(Value::as_bool) == Some(true) {
        detect(app);
    }
    let trouble: Vec<_> = app.surface.links.iter().map(|l| l.trouble.clone()).collect();
    Ok(json!({"units": app.ui.surfaces.units, "keys": app.ui.surfaces.keys, "trouble": trouble}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
