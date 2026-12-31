//! The mixer on a phone (Setup › Phone Mixer): the app serves a page on the local network, and phones that were paired move
//! its faders, keys and transport as a control surface does. Off until it is turned on.

mod musician;
mod server;
pub(crate) mod window;

use crate::SoundApp;
use crate::localization::text;
use crate::mix_window as mix;
use crate::surface::{self, Target};
use orion_model::{TrackId, TrackKind};
use orion_playback::mcu;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use server::{Server, Shared, lock};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const PORT: u16 = 7950;
/// How often phones are told what changed, and how loud it is.
const TOLD_SECONDS: f64 = 0.05;

/// A phone that may use the mixer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phone {
    pub name: String,
    /// The hash of its token: the token itself is only on the phone.
    pub token: String,
    /// The headphone mix it is for, by its track's name: it reaches nothing else. The whole console without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headphones: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub on: bool,
    pub port: u16,
    pub phones: Vec<Phone>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { on: false, port: PORT, phones: Vec::new() }
    }
}

/// What a phone asks for. Nothing else reaches the app from there.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub(crate) enum Do {
    /// A finger, by its number, on a control.
    Hold {
        finger: u8,
        on: Control,
    },
    Move {
        finger: u8,
        way: f32,
    },
    Drop {
        finger: u8,
    },
    /// Back to where nobody had touched it.
    Reset {
        on: Control,
    },
    Mute {
        track: u64,
        value: bool,
    },
    Solo {
        track: u64,
        value: bool,
    },
    Arm {
        track: u64,
        value: bool,
    },
    Insert {
        track: u64,
        slot: usize,
        value: bool,
    },
    Play,
    Stop,
    Record,
    Start,
    ClearSolos,
}

/// A control with a way from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub(crate) enum Control {
    Volume { track: u64 },
    Pan { track: u64, side: usize },
    Send { track: u64, slot: usize },
}

impl Control {
    fn target(self) -> Target {
        match self {
            Control::Volume { track } => Target::Volume(TrackId(track)),
            Control::Pan { track, side } => Target::Pan(TrackId(track), side),
            Control::Send { track, slot } => Target::Send(TrackId(track), slot),
        }
    }
}

/// The page's words, in the app's language.
#[derive(Default)]
struct Texts {
    language: String,
    words: BTreeMap<&'static str, String>,
}

/// The page's words by what it calls them.
const WORDS: [(&str, &str); 20] = [
    ("connect", "Connect this phone"),
    ("code", "Type the six digits that Orion-Studio shows in Setup › Phone Mixer."),
    ("join", "Connect"),
    ("wrong", "That code isn't right, or has changed."),
    ("lost", "Connection lost. Trying again…"),
    ("inserts", "Inserts"),
    ("sends", "Sends"),
    ("pan", "Pan"),
    ("none", "None"),
    ("start", "Return to Start"),
    ("play", "Play"),
    ("stop", "Stop"),
    ("record", "Record"),
    ("clear_solos", "Clear All Solos"),
    ("mute", "Mute"),
    ("solo", "Solo"),
    ("arm", "Record Enable"),
    ("close", "Close"),
    ("browser", "Browser"),
    ("missing", "This session has no headphone mix with your name. Ask at the computer."),
];

/// The phone mixer as it runs now.
#[derive(Default)]
pub(crate) struct PhoneMixer {
    /// The desktop app serves phones; a test or the web never does.
    allowed: bool,
    pub(crate) open: bool,
    server: Option<Server>,
    trouble: Option<String>,
    told_at: f64,
    language: Option<crate::localization::Language>,
    picture: Option<(String, egui::TextureHandle)>,
    /// The computer's addresses, and the one in the picture.
    addresses: Vec<std::net::Ipv4Addr>,
    address: usize,
    /// Whose headphones the code on show opens; the whole console without a name.
    whose: Option<String>,
    /// The controls in musicians' hands, by phone and finger.
    own_hands: BTreeMap<(usize, u8), Control>,
    followed: musician::Followed,
    /// The name and the outputs of the mix about to be made.
    new_mix: (String, u16),
}

impl SoundApp {
    /// Lets the phone mixer open its door when the settings say so: only the desktop app does.
    pub fn allow_phones(&mut self) {
        self.phone.allowed = true;
    }
}

/// Turns the server on and off as the settings say.
fn follow_settings(app: &mut SoundApp, ctx: &egui::Context) {
    let on = app.ui.phones.on && app.phone.allowed;
    if !on {
        (app.phone.server, app.phone.trouble) = (None, None);
        return;
    }
    if app.phone.server.is_none() && app.phone.trouble.is_none() {
        let shared = Arc::new(Shared::default());
        lock(&shared.phones).clone_from(&app.ui.phones.phones);
        app.phone.language = None;
        match Server::start(app.ui.phones.port, shared, ctx.clone()) {
            Ok(server) => {
                log::info!("phone mixer on port {}", server.port);
                app.phone.server = Some(server);
            }
            Err(why) => app.phone.trouble = Some(why),
        }
    }
    let Some(server) = &app.phone.server else { return };
    // A phone that was just paired is kept.
    let phones = lock(&server.shared.phones);
    if *phones != app.ui.phones.phones {
        app.ui.phones.phones.clone_from(&phones);
    }
    drop(phones);
    // The code counts only while it is shown.
    let mut pairing = lock(&server.shared.pairing);
    if !app.phone.open {
        pairing.code = None;
    } else if pairing.code.is_none() || pairing.whose != app.phone.whose {
        *pairing = server::Pairing::new(app.phone.whose.clone());
    }
    drop(pairing);
    let language = crate::localization::current_language();
    if app.phone.language != Some(language) {
        app.phone.language = Some(language);
        *lock(&server.shared.texts) =
            Texts { language: language.id().to_owned(), words: WORDS.iter().map(|(k, w)| (*k, text(w).to_owned())).collect() };
    }
}

fn handle(app: &mut SoundApp, token: &str, asked: Do) {
    // One that was taken off the list meanwhile is out.
    let Some(phone) = app.ui.phones.phones.iter().position(|p| p.token == token) else { return };
    if let Some(name) = app.ui.phones.phones.get(phone).and_then(|p| p.headphones.clone()) {
        let finger = match asked {
            Do::Hold { finger, .. } | Do::Move { finger, .. } | Do::Drop { finger } => finger,
            _ => 0,
        };
        return musician::handle(app, &name, (phone, finger), &asked);
    }
    let set = |app: &mut SoundApp, id: &str, track: u64, value: bool| {
        let _ = app.run(id, json!({"tracks": [track], "value": value}));
    };
    match asked {
        Do::Hold { finger, on } => surface::take_remote(app, (phone, finger), on.target()),
        Do::Move { finger, way } if way.is_finite() => surface::move_remote(app, (phone, finger), Some(way.clamp(0.0, 1.0))),
        Do::Move { .. } => {}
        Do::Drop { finger } => surface::drop_remote(app, (phone, finger)),
        Do::Reset { on } => surface::reset(app, &on.target()),
        Do::Mute { track, value } => set(app, "mix.mute", track, value),
        Do::Solo { track, value } => set(app, "mix.solo", track, value),
        Do::Arm { track, value } => set(app, "mix.record_arm", track, value),
        Do::Insert { track, slot, value } => {
            let _ = app.run("mix.insert_bypass", json!({"track": track, "slot": slot, "value": !value}));
        }
        Do::Play => crate::shortcuts::run_shortcut(app, "transport.play"),
        Do::Stop => crate::shortcuts::run_shortcut(app, "transport.stop"),
        Do::Record => crate::shortcuts::run_shortcut(app, "transport.record"),
        Do::Start => crate::shortcuts::run_shortcut(app, "transport.rtz"),
        Do::ClearSolos => crate::shortcuts::run_shortcut(app, "mix.clear_solos"),
    }
}

/// Where a run of moves of the same finger ended.
fn settled(asked: Vec<(String, Do)>) -> Vec<(String, Do)> {
    let mut out: Vec<(String, Do)> = Vec::with_capacity(asked.len());
    for (phone, d) in asked {
        if let (Some((last, Do::Move { finger: a, way })), Do::Move { finger: b, way: to }) = (out.last_mut(), &d)
            && *last == phone
            && a == b
        {
            *way = *to;
        } else {
            out.push((phone, d));
        }
    }
    out
}

/// Follows the phones, once a frame, before the control surfaces.
pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    musician::follow_tracks(app);
    if !app.ui.phones.on && app.phone.server.is_none() {
        return;
    }
    follow_settings(app, ctx);
    let Some(server) = &app.phone.server else { return };
    let asked = std::mem::take(&mut *lock(&server.shared.waiting));
    for (phone, d) in settled(asked) {
        handle(app, &phone, d);
    }
}

/// A track's strip as the page draws it.
fn strip(app: &SoundApp, id: TrackId) -> Option<Value> {
    let track = app.engine.session().track(id)?;
    let m = &track.mixer;
    let (way, db) = surface::read(app, &Target::Volume(id))?;
    let round = |way: f32| (f64::from(way) * 1000.0).round() / 1000.0;
    let pans: Vec<Value> =
        (0..m.pan.len().min(2)).filter_map(|side| surface::read(app, &Target::Pan(id, side))).map(|(w, t)| json!([round(w), t])).collect();
    let inserts: Vec<Value> = m
        .inserts
        .iter()
        .enumerate()
        .filter_map(|(slot, i)| Some((slot, i.as_ref()?)))
        .map(|(slot, i)| json!({"slot": slot, "name": mix::shown_name(i), "on": !i.bypass}))
        .collect();
    let sends: Vec<Value> = (0..m.sends.len())
        .filter_map(|slot| {
            let to = mix::output_name(app, &m.sends.get(slot)?.as_ref()?.target);
            let (w, t) = surface::read(app, &Target::Send(id, slot))?;
            Some(json!({"slot": slot, "name": to, "way": round(w), "text": t}))
        })
        .collect();
    let [r, g, b] = track.color;
    // A master, a VCA or a folder records nothing and isn't soloed as a track is.
    let records = matches!(track.kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Instrument);
    Some(json!({
        "id": id.0, "name": track.name, "color": format!("#{r:02x}{g:02x}{b:02x}"), "way": round(way), "text": db, "pan": pans,
        "mute": m.mute, "solo": (track.kind != TrackKind::Master).then_some(m.solo), "arm": records.then_some(m.record_arm),
        "inserts": inserts, "sends": sends, "master": track.kind == TrackKind::Master,
    }))
}

/// The marks beside a fader.
fn marks() -> Vec<Value> {
    [10.0, 5.0, 0.0, -5.0, -10.0, -20.0, -30.0, -40.0, -60.0].iter().map(|db: &f32| json!([mcu::way(*db), format!("{}", db.abs())])).collect()
}

/// Tells the phones what the mixer shows, once a frame, after the app is where it will be.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(server) = &app.phone.server else { return };
    let shared = Arc::clone(&server.shared);
    let watching = lock(&shared.watching).clone();
    let roles: BTreeSet<Option<String>> = app.ui.phones.phones.iter().filter(|p| watching.contains(&p.token)).map(|p| p.headphones.clone()).collect();
    if roles.is_empty() {
        return;
    }
    if app.is_playing() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(TOLD_SECONDS));
    }
    let wait = TOLD_SECONDS - (app.uptime - app.phone.told_at);
    if wait > 0.0 {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        return;
    }
    for role in &roles {
        let (state, meters) = role.as_ref().map_or_else(|| console(app), |name| musician::show(app, name));
        shared.tell(role.as_deref(), &state.to_string(), &meters.to_string());
    }
    app.phone.told_at = app.uptime;
}

/// How loud a track is, from 0 to 100 as meters show it, `by` decibels off.
fn loud(app: &SoundApp, track: TrackId, by: f32) -> u8 {
    let peak = app.meters.get(&track).map_or(0.0, |m| m.level.into_iter().fold(0.0f32, f32::max));
    (crate::widgets::meter_pos(20.0 * peak.max(1e-7).log10() + by) * 100.0).round() as u8
}

/// The whole console, for the engineer's phones.
fn console(app: &SoundApp) -> (Value, Value) {
    let tracks = mix::shown_tracks(app);
    let s = app.engine.session();
    let strips: Vec<Value> = tracks.iter().filter_map(|t| strip(app, *t)).collect();
    let state =
        json!({"session": s.name, "playing": app.is_playing(), "recording": app.engine.transport.recording, "marks": marks(), "tracks": strips});
    let loud: Vec<u8> = tracks.iter().map(|t| loud(app, *t, 0.0)).collect();
    (state, json!({"at": s.format_position(app.position(), s.edit.main_counter), "loud": loud}))
}

/// `ui.phone_mixer`: `{on?: bool, forget?: name, whose?: a headphone mix, or null for the console}` → the settings, the address
/// and the phones.
pub(crate) fn run(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if let Some(on) = p.get("on").and_then(Value::as_bool) {
        app.ui.phones.on = on;
        app.phone.trouble = None;
    }
    if let Some(name) = p.get("forget").and_then(Value::as_str) {
        forget(app, |phone| phone.name == name);
    }
    if let Some(whose) = p.get("whose") {
        let name = whose.as_str().map(str::to_owned);
        if let Some(name) = name.as_ref().filter(|n| !musician::mixes(app).any(|t| t.name == **n)) {
            return Err(format!("no headphone mix named \"{name}\""));
        }
        app.phone.whose = name;
    }
    let names: Vec<&str> = app.ui.phones.phones.iter().map(|p| p.name.as_str()).collect();
    Ok(json!({"on": app.ui.phones.on, "running": app.phone.server.is_some(), "address": address(app), "phones": names, "trouble": app.phone.trouble}))
}

fn address(app: &SoundApp) -> Option<String> {
    let server = app.phone.server.as_ref()?;
    server::addresses().first().map(|ip| format!("http://{ip}:{}", server.port))
}

/// The phones of the headphone mix called `was` go on with it as `name`.
fn rename_mix(app: &mut SoundApp, was: &str, name: &str) {
    let old = Some(was.to_owned());
    if app.phone.whose == old {
        app.phone.whose = Some(name.to_owned());
    }
    for phone in app.ui.phones.phones.iter_mut().filter(|p| p.headphones == old) {
        phone.headphones = Some(name.to_owned());
    }
    if let Some(server) = &app.phone.server {
        lock(&server.shared.phones).clone_from(&app.ui.phones.phones);
    }
}

/// Takes the phones `which` picks off the list: they are out at once.
fn forget(app: &mut SoundApp, which: impl Fn(&Phone) -> bool) {
    app.ui.phones.phones.retain(|p| !which(p));
    if let Some(server) = &app.phone.server {
        lock(&server.shared.phones).clone_from(&app.ui.phones.phones);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
