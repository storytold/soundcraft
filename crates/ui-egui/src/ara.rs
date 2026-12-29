//! ARA plugins (Melodyne and the like) in the app: Track and Clip › ARA Plugins, which put one on a track's clips and
//! open its window, and, while one is there, the session's selection for that window and what it asks of the transport.

use crate::SoundApp;
use crate::localization::text;
use serde_json::{Value, json};
use soundcraft_dsp::ara::AraRequest;
use soundcraft_engine::plugin_catalog;
use soundcraft_model::{Track, TrackId, TrackKind};

/// `ui.ara_edit {plugin?, track?}`: puts the plugin on the first insert of the track (default: the tracks of the
/// selection) unless it is there already, and opens its window.
pub(crate) const COMMAND: &str = "ui.ara_edit";
/// The menus' catalog submenus, whose one leaf opens [`window`] while no ARA plugin is installed.
pub(crate) const MENUS: [&str; 2] = ["Track > ARA Plugins", "Clip > ARA Plugins"];

/// The installed plugins that speak ARA, by name.
fn installed() -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> =
        plugin_catalog::entries_with(false, false, |_| false).into_iter().filter(|p| p.ara).map(|p| (p.id, p.name)).collect();
    all.sort_by_key(|(_, name)| name.to_lowercase());
    all
}

/// Draws one of [`MENUS`]' contents. False when there is nothing to offer: the caller says so.
pub(crate) fn menu(app: &mut SoundApp, ui: &mut egui::Ui) -> bool {
    if soundcraft_vst3_host::cached().is_none() {
        // As in the plugin menus: a first scan loads every plugin, so it runs only when asked.
        crate::mix_window::scan_vst3_button(ui);
        return true;
    }
    let all = installed();
    if all.is_empty() {
        return false;
    }
    let ready = !targets(app).is_empty();
    for (id, name) in all {
        let item = ui.add_enabled(ready, egui::Button::new(name)).on_disabled_hover_text(text("Select an audio track or clip"));
        if item.clicked() {
            if let Err(e) = app.run(COMMAND, json!({"plugin": id})) {
                app.ui.status = e;
            }
            ui.close();
        }
    }
    true
}

/// Window › ARA Plugins: the installed plugins that speak ARA, to open on the selected track or clip.
pub(crate) fn window(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_ara_plugins;
    if !open {
        return;
    }
    let shown = crate::window_style::window(text("ARA Plug-ins"))
        .id(egui::Id::unique("ARA Plug-ins"))
        .default_pos(ctx.content_rect().center() - egui::vec2(180.0, 100.0))
        .open(&mut open)
        .default_width(360.0)
        .show(ctx, |ui| {
            ui.label(text("They edit the sound of a track or clip in its place. Select one, then choose a plug-in."));
            ui.separator();
            if !menu(app, ui) {
                ui.label(text("No installed plug-in speaks ARA."));
            }
            ui.separator();
            if ui.button(text("Plugin Manager")).clicked() {
                app.ui.show_plugins = true;
            }
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_ara_plugins = open;
}

/// The audio tracks a menu item works on: those of the selected clips, else the selected ones.
fn targets(app: &SoundApp) -> Vec<TrackId> {
    let s = app.engine.session();
    let audio = |t: &&Track| t.kind == TrackKind::Audio;
    let clips = &s.edit.selected_clips;
    let with_clips: Vec<TrackId> = s.tracks.iter().filter(audio).filter(|t| t.clips().iter().any(|c| clips.contains(&c.id))).map(|t| t.id).collect();
    if with_clips.is_empty() {
        s.tracks.iter().filter(audio).filter(|t| s.edit.selected_tracks.contains(&t.id)).map(|t| t.id).collect()
    } else {
        with_clips
    }
}

pub(crate) fn command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    (id == COMMAND).then(|| edit(app, p))
}

fn edit(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let named = soundcraft_engine::cmd::track_param(&app.engine, COMMAND, p, "track").map_err(|e| e.to_string())?;
    let tracks = named.map_or_else(|| targets(app), |t| vec![t]);
    if soundcraft_vst3_host::cached().is_none() {
        soundcraft_vst3_host::scan();
    }
    let plugin = match p.get("plugin").and_then(Value::as_str) {
        Some(id) => id.to_string(),
        None => installed().into_iter().next().ok_or("no ARA plugin is installed")?.0,
    };
    if !installed().iter().any(|(id, _)| *id == plugin) {
        return Err(format!("{COMMAND}: `{plugin}` is not an ARA plugin"));
    }
    if tracks.is_empty() {
        return Err(text("Select an audio track or clip").to_string());
    }
    // Checked for every track before the first is changed.
    let mut to_insert = Vec::new();
    for id in &tracks {
        let t = app.engine.session().track(*id).ok_or_else(|| format!("{COMMAND}: no track {}", id.0))?;
        if t.kind != TrackKind::Audio {
            return Err(format!("{}: an ARA plugin edits audio clips, and this is not an audio track", t.name));
        }
        match t.mixer.inserts.get(soundcraft_mix::ARA_SLOT).and_then(Option::as_ref) {
            Some(i) if i.plugin == plugin => {}
            Some(_) => return Err(format!("{}: insert A is taken; an ARA plugin works there, so move that plugin down first", t.name)),
            None => to_insert.push(*id),
        }
    }
    for t in &to_insert {
        app.run("mix.insert", json!({"track": t.0, "slot": soundcraft_mix::ARA_SLOT, "plugin": plugin}))?;
    }
    for (i, t) in tracks.iter().enumerate() {
        app.run("window.plugin", json!({"track": t.0, "slot": soundcraft_mix::ARA_SLOT, "keep": i > 0}))?;
    }
    Ok(json!({"plugin": plugin, "tracks": tracks.iter().map(|t| t.0).collect::<Vec<_>>(), "inserted": to_insert.len()}))
}

impl SoundApp {
    /// Once a frame: tells the windows of ARA plugins what is selected, and does what they asked of the transport.
    pub(crate) fn serve_ara(&mut self) {
        let Some(player) = &self.player else { return };
        let s = self.engine.session();
        let rate = s.sample_rate.as_f64().max(1.0);
        let range = s.edit.selection;
        let range = (range.end > range.start).then(|| (range.start as f64 / rate, range.end as f64 / rate));
        let selected = |track: TrackId| {
            let t = s.track(track)?;
            let mut clips: Vec<u64> = t.clips().iter().filter(|c| s.edit.selected_clips.contains(&c.id)).map(|c| c.id.0).collect();
            if clips.is_empty() && s.edit.selected_tracks.contains(&track) {
                clips = t.clips().iter().filter(|c| c.range().overlaps(&s.edit.selection)).map(|c| c.id.0).collect();
            }
            Some((clips, range))
        };
        self.ara_notes = if s.edit.flag("view.clip.ara_note_overlay") { player.ara_notes().into_iter().collect() } else { Default::default() };
        for r in player.serve_ara(selected) {
            let at = |seconds: f64| ((seconds * rate).round() as i64).max(0);
            let done = match r {
                AraRequest::Play => self.run("transport.play", json!({})),
                AraRequest::Stop => self.run("transport.stop", json!({})),
                AraRequest::Locate(to) => self.run("transport.locate", json!({"at": at(to)})),
                AraRequest::Cycle(start, len) => self.run("edit.select", json!({"start": at(start), "end": at(start + len.max(0.0))})),
                AraRequest::EnableCycle(on) => self.run("options.loop_playback", json!({"value": on})),
            };
            if let Err(e) = done {
                log::debug!("an ARA plugin's request ({r:?}) was not followed: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Services, SoundApp};
    use soundcraft_dsp::ara::AraNote;

    /// View › Clip › ARA Note Overlay: a bar for each note, higher for a higher one, where it sounds.
    #[test]
    fn the_notes_of_a_clip_are_drawn_over_it() {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1500.0, 950.0))
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(4);
        let bars = |h: &egui_kittest::Harness<'_, SoundApp>| -> Vec<egui::Rect> {
            let bar = |s: &egui::epaint::ClippedShape| match &s.shape {
                egui::Shape::Rect(r) if r.fill == egui::Color32::from_rgb(255, 176, 64) => Some(r.rect),
                _ => None,
            };
            h.output().shapes.iter().filter_map(bar).collect()
        };
        assert!(bars(&h).is_empty());
        let s = h.state().engine.session();
        let t = s.tracks.iter().find(|t| t.kind == soundcraft_model::TrackKind::Audio && !t.clips().is_empty()).unwrap();
        let (track, clip) = (t.id, t.clips()[0].clone());
        let start = clip.start as f64 / s.sample_rate.as_f64();
        let note = |at: f64, pitch: f32| AraNote { start: start + at, length: 0.5, pitch: Some(pitch), level: 1.0 };
        let notes = std::collections::HashMap::from([(clip.id.0, vec![note(0.0, 60.0), note(0.5, 72.0)])]);
        h.state_mut().ara_notes.insert(track, std::sync::Arc::new(notes));
        h.run_steps(2);
        let drawn = bars(&h);
        assert_eq!(drawn.len(), 2, "{drawn:?}");
        assert!(drawn[1].center().y < drawn[0].center().y && (drawn[1].min.x - drawn[0].max.x).abs() < 1.5, "{drawn:?}");
    }
}
