//! A musician's phone: it shows the mix in their headphones as strips, and changes nothing else.

use super::{Control, Do, marks};
use crate::SoundApp;
use orion_engine::headphones::{bus, send_slot};
use orion_model::{Track, TrackId};
use orion_playback::mcu;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The metronome's strip on the page: no track has this number.
const CLICK: u64 = 0;

/// The headphone mixes of the session.
pub(super) fn mixes(app: &SoundApp) -> impl Iterator<Item = &Track> {
    app.engine.session().tracks.iter().filter(|t| bus(t).is_some())
}

fn named<'a>(app: &'a SoundApp, name: &str) -> Option<&'a Track> {
    mixes(app).find(|t| t.name == name)
}

/// The tracks as they were looked at last, to tell those that are new.
#[derive(Default)]
pub(super) struct Followed {
    looked: Option<(u64, u64)>,
    tracks: BTreeSet<TrackId>,
    /// The mixes by name, to notice one that got another.
    names: Vec<(TrackId, String)>,
}

/// Gives every track that is new its place in the musicians' headphones, and phones follow a mix that is renamed.
pub(super) fn follow_tracks(app: &mut SoundApp) {
    let now = (app.engine.session_serial(), app.engine.revision);
    if app.phone.followed.looked == Some(now) {
        return;
    }
    let same_session = app.phone.followed.looked.is_some_and(|(serial, _)| serial == now.0);
    let tracks: BTreeSet<TrackId> = app.engine.session().tracks.iter().map(|t| t.id).collect();
    let mut names: Vec<(TrackId, String)> = mixes(app).map(|t| (t.id, t.name.clone())).collect();
    if same_session {
        let new: Vec<TrackId> = tracks.difference(&app.phone.followed.tracks).copied().collect();
        for (mix, _) in names.iter().filter(|_| !new.is_empty()) {
            // (none of them may have a sound to send)
            let _ = app.engine.execute("mix.headphones_add", &json!({"track": mix, "tracks": new}));
        }
        for (id, was) in std::mem::take(&mut app.phone.followed.names) {
            if let Some((_, name)) = names.iter_mut().find(|(i, name)| *i == id && *name != was) {
                super::rename_mix(app, &was, name);
            }
        }
    }
    app.phone.followed = Followed { looked: Some((now.0, app.engine.revision)), tracks, names };
}

/// What the musician asks for, in the mix called `name`.
pub(super) fn handle(app: &mut SoundApp, name: &str, by: (usize, u8), asked: &Do) {
    let Some(mix) = named(app, name).map(|t| t.id.0) else { return };
    match *asked {
        Do::Hold { on, .. } => {
            app.phone.own_hands.insert(by, on);
        }
        Do::Move { way, .. } if way.is_finite() => {
            if let Some(on) = app.phone.own_hands.get(&by).copied() {
                put(app, mix, on, way.clamp(0.0, 1.0));
            }
        }
        Do::Drop { .. } => {
            app.phone.own_hands.remove(&by);
        }
        Do::Reset { on } => put(app, mix, on, if matches!(on, Control::Pan { .. }) { 0.5 } else { mcu::way(0.0) }),
        Do::Mute { track: CLICK, value } => set(app, json!({"track": mix, "click_db": if value { -144.0 } else { 0.0 }})),
        Do::Mute { track, value } if track == mix => set(app, json!({"track": mix, "mute": value})),
        Do::Mute { track, value } => set(app, json!({"track": mix, "of": track, "mute": value})),
        // The console and the transport are the engineer's.
        _ => {}
    }
}

fn set(app: &mut SoundApp, what: Value) {
    if let Err(e) = app.engine.execute("mix.headphones_set", &what) {
        log::debug!("phone mixer: {e}");
    }
}

fn put(app: &mut SoundApp, mix: u64, on: Control, way: f32) {
    let db = mcu::level(way);
    set(
        app,
        match on {
            Control::Volume { track: CLICK } => json!({"track": mix, "click_db": db}),
            Control::Volume { track } if track == mix => json!({"track": mix, "level_db": db}),
            Control::Volume { track } => json!({"track": mix, "of": track, "level_db": db}),
            Control::Pan { track, side: 0 } => json!({"track": mix, "of": track, "pan": way * 2.0 - 1.0}),
            Control::Pan { .. } | Control::Send { .. } => return,
        },
    );
}

fn strip(id: u64, name: &str, [r, g, b]: [u8; 3], db: f32, mute: bool, pan: Option<f32>) -> Value {
    let round = |way: f32| (f64::from(way) * 1000.0).round() / 1000.0;
    let pan: Vec<Value> = pan.into_iter().map(|p| json!([round((p + 1.0) / 2.0), crate::widgets::pan_text(p)])).collect();
    json!({
        "id": id, "name": name, "color": format!("#{r:02x}{g:02x}{b:02x}"), "way": round(mcu::way(db)), "text": crate::widgets::db_text(db),
        "mute": mute, "pan": pan, "solo": null, "arm": null, "inserts": [], "sends": [], "master": false,
    })
}

/// What the page shows of the mix called `name`: its strips, and how loud they are.
pub(super) fn show(app: &SoundApp, name: &str) -> (Value, Value) {
    let s = app.engine.session();
    let at = s.format_position(app.position(), s.edit.main_counter);
    let Some((mix, click)) = named(app, name).and_then(|t| Some((t, t.mixer.headphones?.click_db))) else {
        return (json!({"session": name, "musician": true, "missing": true, "marks": marks(), "tracks": []}), json!({"at": at, "loud": []}));
    };
    let (mut strips, mut loud) = (Vec::new(), Vec::new());
    for t in &s.tracks {
        let Some(send) = send_slot(t, mix).and_then(|slot| t.mixer.sends.get(slot)?.as_ref()) else { continue };
        let pan = (t.mixer.pan.len() == 1).then_some(send.pan);
        strips.push(strip(t.id.0, &t.name, t.color, send.level_db, send.mute, pan));
        // The meter reads after the main fader, which this mix doesn't hear.
        let by = if send.mute || t.mixer.volume_db < -60.0 { -144.0 } else { send.level_db - t.mixer.volume_db };
        loud.push(super::loud(app, t.id, by));
    }
    strips.push(strip(CLICK, crate::localization::text("Click"), [96, 96, 104], click, click <= -100.0, None));
    loud.push(0);
    let mut own = strip(mix.id.0, crate::localization::text("Volume"), [140, 140, 140], mix.mixer.volume_db, mix.mixer.mute, None);
    own["master"] = json!(true);
    strips.push(own);
    loud.push(super::loud(app, mix.id, 0.0));
    let state = json!({"session": name, "musician": true, "playing": app.is_playing(), "recording": app.engine.transport.recording, "marks": marks(), "tracks": strips});
    (state, json!({"at": at, "loud": loud}))
}
