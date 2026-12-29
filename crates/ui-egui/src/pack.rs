//! The plug-ins that stand in for the built-in effects ([`soundcraft_engine::pack`]) in the menus.

use crate::SoundApp;
use crate::localization::text;
use serde_json::json;
use soundcraft_engine::pack::{Installed, Kind, MENUS, PackPlugin};
use soundcraft_model::TrackKind;

/// Their menus, for the insert (`instruments` false) or instrument picker. The one chosen.
pub(crate) fn menus(ui: &mut egui::Ui, wanted: impl Fn(Kind) -> bool) -> Option<&'static PackPlugin> {
    some_menus(ui, |_, list| list.iter().any(|p| wanted(p.kind)))
}

/// The menus that `wanted` says, by name and plug-ins.
pub(crate) fn some_menus(ui: &mut egui::Ui, wanted: impl Fn(&str, &[PackPlugin]) -> bool) -> Option<&'static PackPlugin> {
    let mut chosen = None;
    for (menu, plugins) in MENUS.iter().filter(|(m, l)| wanted(m, l)) {
        ui.menu_button(text(menu), |ui| {
            for p in *plugins {
                if ui.button(text(p.name)).clicked() {
                    chosen = Some(p);
                    ui.close();
                }
            }
        });
    }
    chosen
}

/// RELAY, under the menus: it plays the track through outboard hardware, so it goes on the selected track.
pub(crate) fn relay(ui: &mut egui::Ui) -> Option<&'static PackPlugin> {
    const RELAY: PackPlugin = PackPlugin {
        name: soundcraft_dsp::plugins::relay::INFO.name,
        kind: Kind::Analyzer,
        found: soundcraft_engine::pack::Found::BuiltIn(soundcraft_dsp::plugins::relay::ID),
        home: "",
    };
    ui.separator();
    let button = ui.button(RELAY.name).on_hover_text(text("Outboard hardware as an insert, on the selected track"));
    button.clicked().then_some(&RELAY)
}

impl SoundApp {
    /// The id to insert `p` by; says why when it isn't there.
    pub(crate) fn pack_id(&mut self, p: &PackPlugin) -> Option<String> {
        let name = text(p.name);
        let why = match p.installed() {
            Installed::Yes(id) => return Some(id),
            Installed::NotScanned => {
                self.look_for_plugins();
                crate::localized_format!("The plug-ins are being read. Choose {name} again in a moment.", name = name)
            }
            Installed::No => crate::localized_format!("{name} isn't installed. It is at {home}", name = name, home = p.home),
        };
        self.ui.say(why);
        None
    }

    /// Reads the plug-ins there are, beside what the app does, so that the lists have them without being asked.
    pub fn look_for_plugins(&mut self) {
        if let Err(e) = self.engine.execute("plugins.scan", &json!({"background": true})) {
            log::info!("plug-ins not read: {e}");
        }
    }
}

/// `p` chosen in the audio processing menu: an effect is tried on the selected clips, and without any goes on the
/// selected track, as an analyzer does; an instrument goes on the selected instrument track, or a new one.
pub(crate) fn process(app: &mut SoundApp, p: &PackPlugin) {
    let Some(id) = app.pack_id(p) else { return };
    let s = app.engine.session();
    let clips = s.edit.selected_clips.iter().any(|c| s.find_clip(*c).is_some_and(|(_, c)| c.is_audio()));
    let done = match p.kind {
        Kind::Instrument => play(app, p, &id),
        Kind::Effect if clips => app.try_on_clips(&id).map(|_| ()),
        Kind::Effect | Kind::Analyzer => insert(app, &id),
    };
    if let Err(why) = done {
        app.ui.say(crate::localization::error_text(&why));
    }
}

fn insert(app: &mut SoundApp, id: &str) -> Result<(), String> {
    let s = app.engine.session();
    let track = s.edit.selected_tracks.iter().copied().find(|t| s.track(*t).is_some());
    let track = track.ok_or_else(|| text("Select a track or audio clips first").to_owned())?;
    let made = app.run("mix.insert", json!({"track": track.0, "plugin": id}))?;
    if let Some(slot) = made["slot"].as_u64().and_then(|s| usize::try_from(s).ok()) {
        app.defer_open((track, slot), true, false);
    }
    Ok(())
}

fn play(app: &mut SoundApp, p: &PackPlugin, id: &str) -> Result<(), String> {
    let s = app.engine.session();
    let on = |t: &&soundcraft_model::Track| t.kind == TrackKind::Instrument && s.edit.selected_tracks.contains(&t.id);
    let track = match s.tracks.iter().find(on).map(|t| t.id.0) {
        Some(t) => t,
        None => {
            let made = app.run("track.new", json!({"kind": "instrument", "name": p.name}))?;
            made["tracks"][0].as_u64().ok_or("no track was made")?
        }
    };
    app.run("mix.instrument", json!({"track": track, "plugin": id}))?;
    app.defer_open((soundcraft_model::TrackId(track), soundcraft_mix::INSTRUMENT_SLOT), true, false);
    Ok(())
}
