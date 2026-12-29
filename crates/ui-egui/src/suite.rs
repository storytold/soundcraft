//! The AudioSuite menu's own plugins: one goes into a free insert of the selected clip's track, where it is set in its own
//! window and heard with Play; Process puts its sound into the selected clips (`audiosuite.insert`) and takes it out again.

use crate::SoundApp;
use crate::localization::text;
use serde_json::{Value, json};
use soundcraft_model::{ClipId, TrackId};

/// The plugin being tried on the clips.
#[derive(Debug, Clone, PartialEq)]
pub struct Suite {
    /// The session it belongs to (`SoundApp::doc_epoch`).
    document: u64,
    track: TrackId,
    slot: usize,
    plugin: String,
    name: String,
    /// Another insert comes before it, so it is heard after that one.
    behind: bool,
}

fn selected_audio(app: &SoundApp) -> Vec<(TrackId, ClipId)> {
    let s = app.engine.session();
    let clips = s.edit.selected_clips.iter();
    clips.filter_map(|id| s.find_clip(*id).filter(|(_, c)| c.is_audio()).map(|(t, _)| (t, *id))).collect()
}

impl SoundApp {
    /// Tries `plugin` on the selected audio clips. What was being tried before is taken out first.
    pub(crate) fn try_on_clips(&mut self, plugin: &str) -> Result<Value, String> {
        let Some(&(track, _)) = selected_audio(self).first() else {
            return Err(text("Select the audio clips to process first").to_string());
        };
        self.stop_trying();
        let inserts = self.engine.session().track(track).map(|t| t.mixer.inserts.iter().map(Option::is_some).collect::<Vec<_>>());
        let inserts = inserts.unwrap_or_default();
        let Some(slot) = inserts.iter().take(soundcraft_model::INSERT_SLOTS).position(|used| !used) else {
            return Err(text("All the inserts of this track are in use: free one first").to_string());
        };
        self.run("mix.insert", json!({"track": track.0, "slot": slot, "plugin": plugin}))?;
        let name = crate::mix_window::plugin_info(plugin).map_or_else(|| plugin.to_string(), |i| i.name.to_string());
        self.suite = Some(Suite { document: self.doc_epoch, track, slot, plugin: plugin.to_string(), name, behind: inserts[..slot].contains(&true) });
        self.defer_open((track, slot), true, false);
        Ok(json!({"track": track.0, "slot": slot}))
    }

    /// The plugin being tried, while it still sits where it was put: an undo or another session ends it.
    fn trying(&mut self) -> Option<Suite> {
        let s = self.suite.clone()?;
        let held = s.document == self.doc_epoch
            && self.engine.session().track(s.track).and_then(|t| t.mixer.inserts.get(s.slot)?.as_ref()).is_some_and(|i| i.plugin == s.plugin);
        if !held {
            self.suite = None;
        }
        held.then_some(s)
    }

    /// Takes the plugin being tried out of its insert.
    fn stop_trying(&mut self) {
        if let Some(s) = self.trying() {
            let _ = self.run("mix.insert_remove", json!({"track": s.track.0, "slot": s.slot}));
        }
        self.suite = None;
    }

    /// Puts what the plugin does into the selected clips.
    fn process_clips(&mut self) -> Result<Value, String> {
        let s = self.trying().ok_or_else(|| text("No plugin is being tried on the clips").to_string())?;
        let reply = self.run("audiosuite.insert", json!({"track": s.track.0, "slot": s.slot}))?;
        self.suite = None;
        let count = reply["processed"].as_u64().unwrap_or(0);
        self.ui.say(crate::localized_format!("{plugin}: {count} clip(s) processed", plugin = s.name, count = count));
        Ok(reply)
    }
}

/// `ui.audiosuite`: `{plugin: id}` tries a plugin on the selected clips, `{process: true}` puts it into them and
/// `{cancel: true}` takes it out; with none of them, what is being tried.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let on = |key: &str| p.get(key).and_then(Value::as_bool) == Some(true);
    if let Some(plugin) = p.get("plugin").and_then(Value::as_str) {
        return app.try_on_clips(plugin);
    }
    if on("process") {
        return app.process_clips();
    }
    if on("cancel") {
        app.stop_trying();
    }
    Ok(app.trying().map_or(Value::Null, |s| json!({"track": s.track.0, "slot": s.slot, "plugin": s.plugin})))
}

/// Says why on the status line when a menu's or the window's action failed.
fn say_error(app: &mut SoundApp, result: Result<Value, String>) {
    if let Err(e) = result {
        app.ui.say(crate::localization::error_text(&e));
    }
}

/// The top of the AudioSuite menu: the person's own plugins.
pub(crate) fn menu(app: &mut SoundApp, ui: &mut egui::Ui) {
    if let Some(plugin) = crate::mix_window::own_effects(app, ui) {
        let tried = app.try_on_clips(&plugin);
        say_error(app, tried);
        ui.close();
    }
}

/// The small window that stays open while a plugin is tried.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(s) = app.trying() else { return };
    let clips = selected_audio(app).len();
    let bypassed = app.engine.session().track(s.track).and_then(|t| t.mixer.inserts.get(s.slot)?.as_ref()).is_some_and(|i| i.bypass);
    let mut open = true;
    let mut listening = !bypassed;
    let (mut process, mut cancel, mut window) = (false, false, false);
    crate::window_style::window(crate::localized_format!("AudioSuite · {title}", title = s.name.as_str()))
        .id(egui::Id::unique("audiosuite-own-plugin"))
        .open(&mut open)
        .resizable(false)
        .default_width(330.0)
        .default_pos(egui::pos2(60.0, 120.0))
        .show(ctx, |ui| {
            ui.label(text("Press Play to hear the plugin while you set it, then process the clips."));
            if s.behind {
                ui.label(
                    egui::RichText::new(text("You hear it after the inserts already on the track; only this plugin goes into the clips.")).small(),
                );
            }
            ui.label(match clips {
                0 => text("Select the audio clips to process first").to_string(),
                n => crate::localized_format!("Selected audio clips: {count}", count = n),
            });
            ui.checkbox(&mut listening, text("Hear the plugin (untick to compare)"));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let button = egui::Button::new(egui::RichText::new(text("Process the Clips")).strong());
                process = ui.add_enabled(clips > 0, button).clicked();
                window = ui.button(text("Show the Plugin")).clicked();
                cancel = ui.button(text("Cancel")).clicked();
            });
        });
    if listening == bypassed {
        let _ = app.run("mix.insert_bypass", json!({"track": s.track.0, "slot": s.slot, "value": !listening}));
    }
    if window {
        app.show_plugin_window((s.track, s.slot), false);
    }
    if process {
        let done = app.process_clips();
        say_error(app, done);
    } else if cancel || !open {
        app.stop_trying();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;

    fn with_clip() -> (SoundApp, u64, u64) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let track = app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
        let v = app.run("audiosuite.process", json!({"process": "signal_generator", "tracks": [track], "start": 0, "end": 24_000})).unwrap();
        let clip = v["clips"][0].as_u64().unwrap();
        (app, track, clip)
    }

    fn insert(app: &SoundApp, track: u64, slot: usize) -> Option<String> {
        app.engine.session().track(TrackId(track)).unwrap().mixer.inserts[slot].as_ref().map(|i| i.plugin.clone())
    }

    #[test]
    fn a_plugin_is_tried_then_processed_or_taken_out() {
        let (mut app, track, clip) = with_clip();
        app.run("edit.select", json!({"clips": []})).unwrap();
        assert!(app.try_on_clips("gain").is_err(), "with no clip selected there is nothing to try it on");
        app.run("edit.select", json!({"clips": [clip]})).unwrap();
        app.try_on_clips("gain").unwrap();
        assert_eq!(insert(&app, track, 0).as_deref(), Some("gain"));
        app.try_on_clips("compressor").unwrap();
        assert_eq!(insert(&app, track, 0).as_deref(), Some("compressor"), "the next one takes its place");
        command(&mut app, &json!({"cancel": true})).unwrap();
        assert_eq!((insert(&app, track, 0), app.suite.clone()), (None, None));
        app.try_on_clips("gain").unwrap();
        assert_eq!(command(&mut app, &json!({"process": true})).unwrap()["processed"], 1);
        assert_eq!((insert(&app, track, 0), app.suite.clone()), (None, None));
    }

    #[test]
    fn a_plugin_taken_out_elsewhere_is_no_longer_tried() {
        let (mut app, track, clip) = with_clip();
        app.run("edit.select", json!({"clips": [clip]})).unwrap();
        app.try_on_clips("gain").unwrap();
        app.run("mix.insert_remove", json!({"track": track, "slot": 0})).unwrap();
        app.run("mix.insert", json!({"track": track, "slot": 0, "plugin": "compressor"})).unwrap();
        app.stop_trying();
        assert_eq!(insert(&app, track, 0).as_deref(), Some("compressor"), "what someone put there since stays");
    }
}
