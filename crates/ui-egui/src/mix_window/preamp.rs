//! A strip's preamp: a switch, and its circuit's name, which opens its window. Alt reaches all the tracks, Alt+Shift the
//! selected ones, as on the insert slots.

use super::modifiers::{ALL_TRACKS, SELECTED_TRACKS};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, regular};
use crate::widgets::{icon_button, inset, show_focus};
use egui::{Rect, Sense, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::valvra::MODES;
use soundcraft_engine::cmd::preamp::{is_on, of, takes_one};
use soundcraft_model::{PREAMP_SLOT, Track, TrackId};

/// Which tracks a click on `id`'s switch reaches with these keys held.
fn reached(app: &SoundApp, id: TrackId, keys: egui::Modifiers) -> Vec<TrackId> {
    let s = app.engine.session();
    let takes = |t: &TrackId| *t == id || s.track(*t).is_some_and(takes_one);
    let all: Vec<TrackId> = if ALL_TRACKS.held(keys) {
        s.tracks.iter().map(|t| t.id).collect()
    } else if SELECTED_TRACKS.held(keys) {
        s.edit.selected_tracks.clone()
    } else {
        super::fader_select::along_with(app, id)
    };
    std::iter::once(id).chain(all.into_iter().filter(|t| *t != id)).filter(takes).collect()
}

fn run(app: &mut SoundApp, change: Value) -> bool {
    match app.run("mix.preamp", change) {
        Ok(_) => true,
        Err(why) => {
            app.ui.say(crate::localization::error_text(&why));
            false
        }
    }
}

/// Opens the preamp's window. A track without one gets it turned off, so that looking changes nothing that is heard.
fn open(app: &mut SoundApp, id: TrackId) {
    if app.engine.session().track(id).and_then(of).is_some() || run(app, json!({"track": id.0, "on": false})) {
        app.show_plugin_window((id, PREAMP_SLOT), false);
    }
}

/// The switch and the name in `r`: under each other, or beside each other where there is one row's room.
pub(crate) fn controls(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let t = Tokens::current();
    let id = track.id;
    let on = is_on(track);
    let tall = r.height() > 30.0;
    let switch = Rect::from_min_size(r.min + vec2(1.0, 0.5), vec2(17.0, 17.0));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(switch));
    let name = crate::localized_format!("Preamp of {track}", track = track.name);
    if icon_button(&mut c, switch.size(), "power", on, &name).on_hover_text(text("Turns the preamp on or off")).clicked() {
        let tracks = reached(app, id, ui.input(|i| i.modifiers));
        run(app, json!({"tracks": tracks, "on": !on}));
    }
    let face = if tall { Rect::from_min_max(pos2(r.min.x + 2.0, r.min.y + 18.0), r.max - vec2(2.0, 2.0)) } else { r.with_min_x(r.min.x + 20.0) };
    let resp = ui.interact(face, ui.scope_id().with(("preamp", id.0)), Sense::click());
    let now = of(track);
    let mode = now.and_then(|i| i.params.get("mode")).map_or(0, |m| m.round().max(0.0) as usize);
    let shown = if now.is_some() { MODES.get(mode).copied().unwrap_or("Preamp") } else { "Preamp" };
    let shown = text(shown);
    let label = crate::localized_format!("{circuit}, preamp settings of {track}", circuit = shown, track = track.name);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    inset(ui.painter(), face, t.counter_bg);
    let ink = if on { t.counter_text } else { t.text_dim };
    let p = ui.painter().with_clip_rect(face.shrink(1.0).intersect(ui.clip_rect()));
    p.text(face.center(), egui::Align2::CENTER_CENTER, shown, regular(10.0), ink);
    show_focus(ui.painter(), face, &resp);
    if resp.clicked() {
        open(app, id);
    }
    let resp = resp.on_hover_text(text("Opens the preamp: tubes, transformers and their distortion"));
    resp.context_menu(|ui| menu(app, ui, track));
}

fn menu(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    let id = track.id;
    let on = is_on(track);
    let has = of(track).is_some();
    if ui.button(text("Open the Preamp")).clicked() {
        open(app, id);
    }
    for (label, keys) in
        [("Same on Selected Tracks", egui::Modifiers { alt: true, shift: true, ..Default::default() }), ("Same on All Tracks", egui::Modifiers::ALT)]
    {
        let others: Vec<TrackId> = reached(app, id, keys).into_iter().skip(1).collect();
        if ui.add_enabled(has && !others.is_empty(), egui::Button::new(text(label))).clicked() {
            run(app, json!({"tracks": others, "copy_from": id.0, "on": on}));
        }
    }
    if ui.add_enabled(has, egui::Button::new(text("Remove the Preamp"))).clicked() {
        run(app, json!({"track": id.0, "remove": true}));
    }
    // Set in an older session: it still sets the track's level, so it is said and can be taken away.
    let trim = track.mixer.trim_db;
    if trim != 0.0 {
        ui.separator();
        if ui.button(crate::localized_format!("Take away the old input trim ({db} dB)", db = format!("{trim:+.1}"))).clicked() {
            let _ = app.run("mix.trim", json!({"tracks": [id.0], "db": 0.0}));
        }
    }
}
