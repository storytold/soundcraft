//! Plugin thumbnails in the UI: `ui.plugin_thumbnail` captures a plugin's open editor window and
//! keeps it as the plugin's picture (through the engine's `plugins.set_thumbnail`), and the grids
//! draw the kept pictures. The pictures are the user's own grabs of their own plugins, kept in the
//! settings folder on this machine only.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::SoundApp;

/// Whether plugin windows can be captured on this system, so whether to offer it. The command itself says why not.
pub(crate) const CAN_CAPTURE: bool = cfg!(windows);

/// `ui.plugin_thumbnail {track?, slot}`: captures the open editor of the plugin in that insert slot
/// (`slot: "instrument"` for the track's instrument; `track`, an id or name, defaults to the selected one) and keeps
/// it as the plugin's thumbnail. → `{plugin, thumbnail: path}`.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    const ID: &str = "ui.plugin_thumbnail";
    // A track named or numbered is that track or an error, never the selection instead.
    let named = match p.get("track") {
        None | Some(Value::Null) => None,
        Some(_) => soundcraft_engine::cmd::track_param(&app.engine, ID, p, "track").map_err(|e| e.to_string())?,
    };
    let track = match named {
        Some(t) => t,
        None => *app.engine.target_tracks().first().ok_or(format!("{ID}: `track` required (no track is selected)"))?,
    };
    let slot = match p.get("slot") {
        Some(Value::String(s)) if s == "instrument" => soundcraft_mix::INSTRUMENT_SLOT,
        Some(v) => v.as_u64().and_then(|s| usize::try_from(s).ok()).ok_or(format!("{ID}: `slot` must be a slot number or \"instrument\""))?,
        None => return Err(format!("{ID}: `slot` required")),
    };
    let t = app.engine.session().track(track).ok_or_else(|| format!("{ID}: no track {}", track.0))?;
    let plugin = if slot == soundcraft_mix::INSTRUMENT_SLOT {
        t.instrument.as_ref().map(|i| i.plugin.clone())
    } else {
        t.mixer.inserts.get(slot).cloned().flatten().map(|i| i.plugin)
    }
    .ok_or_else(|| format!("{ID}: that slot on {} has no plugin", t.name))?;
    let player = app.player.as_ref().ok_or(format!("{ID}: the audio engine is off, so no plugin window is open"))?;
    let shot = player.capture_editor(track, slot, &plugin).map_err(|e| format!("{ID}: {e}"))?;
    let picture =
        image::RgbaImage::from_raw(shot.width, shot.height, shot.rgba).ok_or_else(|| format!("{ID}: the plugin's window gave a broken picture"))?;
    if blank(&picture) {
        // A window that hasn't drawn yet reads as one colour: saying so beats keeping an empty tile.
        return Err(format!("{ID}: the plugin's window shows no picture yet; try again once it has drawn"));
    }
    let v = keep_capture(app, &plugin, &picture)?;
    // Said aloud too: the picture shows somewhere other than where the focus is.
    let name = crate::mix_window::plugin_info(&plugin).map_or(plugin.as_str(), |i| i.name);
    app.ui.say(crate::localized_format!("Thumbnail kept for {plugin}", plugin = name));
    Ok(v)
}

/// Keeps a captured picture as `plugin`'s thumbnail. The engine scales it and does the only write, under the same
/// write checks as `plugins.set_thumbnail`: nothing is staged on disk first.
fn keep_capture(app: &mut SoundApp, plugin: &str, picture: &image::RgbaImage) -> Result<Value, String> {
    let stored = app.engine.set_plugin_thumbnail(plugin, picture).map_err(|e| format!("ui.plugin_thumbnail: {e}"))?;
    Ok(json!({"plugin": plugin, "thumbnail": stored.display().to_string()}))
}

/// One colour from edge to edge: nothing drawn.
fn blank(picture: &image::RgbaImage) -> bool {
    let mut px = picture.pixels();
    let Some(first) = px.next() else { return true };
    px.all(|p| p == first)
}

/// The kept thumbnails as textures, loaded once each after the plugin list is read again.
#[derive(Clone, Default)]
pub struct Thumbs {
    textures: HashMap<PathBuf, Option<egui::TextureHandle>>,
}

impl std::fmt::Debug for Thumbs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Thumbs").field("loaded", &self.textures.len()).finish()
    }
}

impl Thumbs {
    /// Drops every texture, so pictures replaced or removed meanwhile are read again.
    pub(crate) fn clear(&mut self) {
        self.textures.clear();
    }

    /// The texture for the picture at `path`, read the first time it is asked for; `None` when it
    /// can't be read (the tile is drawn without it).
    pub(crate) fn get(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        self.textures
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                // Read under the thumbnail size limits: a larger picture on disk is refused, not decoded.
                let picture = soundcraft_engine::plugin_thumbnails::read_stored(path).ok()?;
                let size = [picture.width() as usize, picture.height() as usize];
                let color = egui::ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
                Some(ctx.load_texture(format!("plugin-thumbnail:{}", path.display()), color, egui::TextureOptions::LINEAR))
            })
            .clone()
    }
}

/// Paints `tex` over `rect`, filling it (cropped to keep its aspect) with rounded corners.
pub(crate) fn paint(painter: &egui::Painter, rect: egui::Rect, tex: &egui::TextureHandle, rounding: f32) {
    let [w, h] = tex.size();
    if w == 0 || h == 0 {
        return;
    }
    let (img, area) = (w as f32 / h as f32, rect.width() / rect.height().max(1.0));
    // Crop the picture's longer side so it covers the tile without stretching.
    let uv = if img > area {
        let keep = area / img;
        egui::Rect::from_min_max(egui::pos2((1.0 - keep) / 2.0, 0.0), egui::pos2((1.0 + keep) / 2.0, 1.0))
    } else {
        let keep = img / area;
        egui::Rect::from_min_max(egui::pos2(0.0, (1.0 - keep) / 2.0), egui::pos2(1.0, (1.0 + keep) / 2.0))
    };
    painter.add(egui::epaint::RectShape::filled(rect, rounding, egui::Color32::WHITE).with_texture(tex.id(), uv));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;

    fn app_with_settings(dir: &Path) -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.engine.set_settings_dir(dir);
        app
    }

    fn effect() -> String {
        soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).map(|p| p.id.to_string()).unwrap()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sc-ui-thumb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An agent whose write roots leave out the settings folder is refused, and nothing is written there first.
    #[test]
    fn a_capture_refused_by_the_write_roots_writes_nothing() {
        let (settings, agent) = (scratch("settings"), scratch("agent"));
        let roots = soundcraft_engine::file_access::AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        let mut app = app_with_settings(&settings);
        let picture = image::RgbaImage::from_fn(64, 40, |x, y| image::Rgba([x as u8 * 4, y as u8 * 6, 90, 255]));
        let r = soundcraft_engine::file_access::confine(Some(&roots), || keep_capture(&mut app, &effect(), &picture));
        assert!(r.is_err(), "refused: {r:?}");
        let folder = soundcraft_engine::plugin_thumbnails::folder(&settings);
        assert!(!folder.exists(), "nothing written in {}", folder.display());
        let _ = std::fs::remove_dir_all(&settings);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// A capture wider than any picture file the engine reads is still kept, scaled down to the thumbnail size.
    #[test]
    fn a_very_wide_capture_is_kept_scaled_down() {
        let settings = scratch("wide");
        let mut app = app_with_settings(&settings);
        let picture = image::RgbaImage::from_fn(9000, 1000, |x, _| image::Rgba([(x % 251) as u8, 40, 200, 255]));
        let v = keep_capture(&mut app, &effect(), &picture).expect("kept");
        let kept = image::open(v["thumbnail"].as_str().unwrap()).unwrap();
        let (w, h) = (kept.width(), kept.height());
        assert!(w <= soundcraft_engine::plugin_thumbnails::MAX_WIDTH && h <= soundcraft_engine::plugin_thumbnails::MAX_HEIGHT && w > h, "{w}x{h}");
        let _ = std::fs::remove_dir_all(&settings);
    }
}
