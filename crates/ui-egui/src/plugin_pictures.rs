//! The user's own pictures of the plugins: taken with the camera button, kept as files in the settings folder and shown
//! in the plugin browser.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{ColorImage, Rect, TextureHandle, TextureId, Ui, pos2, vec2};

use crate::SoundApp;
use crate::capture::CaptureSlot;
use crate::localization::text;
use crate::plugin_windows::{slot_plugin, window_id};
use crate::theme::Tokens;

/// The most a picture is wide in its file, and the sizes it is shown from: each place takes the nearest above its own,
/// since a picture shrunk by much more than half on the graphics card flickers.
const WIDEST: u32 = 800;
const SIZES: [u32; 4] = [96, 192, 384, 560];
/// A screen of 8K, 4 bytes a pixel.
const MOST_BYTES: usize = 7680 * 4320 * 4;

type Slot = (soundcraft_model::TrackId, usize);

/// One plugin's picture, in `SIZES`.
type Kept = [TextureHandle; SIZES.len()];

/// How a picture is put in a block of another shape.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Fit {
    /// All of it.
    Whole,
    /// Over the whole block, corners rounded, its top kept.
    Cover,
}

/// A window of the app's own being taken: it comes in front first, then the frame is asked for.
struct Taking {
    plugin: String,
    window: Slot,
    passes: u8,
    slot: Option<CaptureSlot>,
}

#[derive(Default)]
pub struct PluginPictures {
    /// The pictures read so far, by plugin; `None` for one that has none.
    kept: HashMap<String, Option<Kept>>,
    taking: Option<Taking>,
}

/// The folder the pictures are in.
pub(crate) fn folder(app: &SoundApp) -> Option<PathBuf> {
    Some(app.engine.settings_dir()?.join("plugin-pictures"))
}

/// The file a plugin's picture is in, by its id.
fn file(folder: Option<&Path>, plugin: &str) -> Option<PathBuf> {
    let name: String = plugin.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') { c } else { '_' }).collect();
    Some(folder?.join(format!("{name}.png")))
}

fn kept(pictures: &mut PluginPictures, folder: Option<&Path>, ctx: &egui::Context, plugin: &str) -> Option<Kept> {
    if let Some(known) = pictures.kept.get(plugin) {
        return known.clone();
    }
    let read = file(folder, plugin).and_then(|f| std::fs::read(f).ok()).and_then(|bytes| image::load_from_memory(&bytes).ok());
    let made = read.map(|picture| {
        let texture = |picture: &image::RgbaImage| {
            let size = [picture.width() as usize, picture.height() as usize];
            ctx.load_texture("plugin picture", ColorImage::from_rgba_unmultiplied(size, picture.as_raw()), egui::TextureOptions::LINEAR)
        };
        SIZES.map(|size| {
            let made = if picture.width() > size { picture.resize(size, u32::MAX, image::imageops::FilterType::CatmullRom) } else { picture.clone() };
            texture(&made.to_rgba8())
        })
    });
    pictures.kept.insert(plugin.to_string(), made.clone());
    made
}

/// Draws the plugin's picture as large as it fits in `r`. False when it has none.
pub(crate) fn draw(app: &mut SoundApp, ui: &Ui, plugin: &str, r: Rect) -> bool {
    let folder = folder(app);
    draw_from(&mut app.plugin_pictures, folder.as_deref(), ui, plugin, r, Fit::Whole)
}

/// `draw` for a list that holds the app: `folder` is `folder(app)`.
pub(crate) fn draw_from(pictures: &mut PluginPictures, folder: Option<&Path>, ui: &Ui, plugin: &str, r: Rect, fit: Fit) -> bool {
    let Some(kept) = kept(pictures, folder, ui.ctx(), plugin) else { return false };
    let [first, .., last] = &kept;
    let of = first.size_vec2();
    let (across, down) = (r.width() / of.x, r.height() / of.y);
    let scale = if fit == Fit::Cover { across.max(down) } else { across.min(down) };
    let size = of * scale;
    let needed = size.x * ui.pixels_per_point();
    let texture = TextureId::from(kept.iter().find(|t| t.size_vec2().x >= needed).unwrap_or(last));
    if fit == Fit::Whole {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(texture, Rect::from_center_size(r.center(), size), whole, egui::Color32::WHITE);
    } else {
        let part = r.size() / size;
        let left = (1.0 - part.x) / 2.0;
        let uv = Rect::from_min_size(pos2(left, 0.0), part);
        ui.painter().add(egui::epaint::RectShape::filled(r, 6.0, egui::Color32::WHITE).with_texture(texture, uv));
    }
    true
}

/// The camera button: takes a picture of the plugin's open window.
pub(crate) fn button(ui: &mut Ui) -> egui::Response {
    let t = Tokens::current();
    let name = text("Take a Picture of the Plugin");
    let resp = ui.add(egui::Button::new("").min_size(vec2(28.0, 22.0)));
    let color = if resp.hovered() { t.text } else { t.text_dim };
    crate::icons::draw(ui.painter(), Rect::from_center_size(resp.rect.center(), vec2(16.0, 16.0)), "camera", color);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp.on_hover_text(text("Take a picture of the plugin: it then shows in the plugin browser"))
}

/// Takes a picture of the plugin in `at`: of its own window when it is open, else of the app's window for it.
pub(crate) fn take(app: &mut SoundApp, at: Slot) {
    let Some(plugin) = slot_plugin(app, at) else { return };
    if app.player().is_some_and(|p| p.editor_open(at.0, at.1)) {
        let shown = app.player().and_then(|p| p.editor_picture(at.0, at.1));
        let picture = shown.and_then(|w| image::RgbImage::from_raw(u32::try_from(w.width).ok()?, u32::try_from(w.height).ok()?, w.rgb));
        match picture {
            Some(picture) => keep(app, &plugin, image::DynamicImage::ImageRgb8(picture)),
            None => app.ui.say(text("Can't take a picture of this window: bring it fully onto the screen and try again.").to_string()),
        }
    } else if app.ui.plugin_windows.contains(&at) {
        app.plugin_pictures.taking = Some(Taking { plugin, window: at, passes: 0, slot: None });
    } else {
        app.ui.say(text("Open the plugin's window first, then take its picture.").to_string());
    }
}

/// Takes a picture of any open window of `plugin`.
pub(crate) fn take_open(app: &mut SoundApp, plugin: &str) {
    let mut open = app.player().map(soundcraft_playback::Player::open_editors).unwrap_or_default();
    open.extend(&app.ui.plugin_windows);
    match open.into_iter().find(|at| slot_plugin(app, *at).as_deref() == Some(plugin)) {
        Some(at) => take(app, at),
        None => app.ui.say(text("Open the plugin's window first, then take its picture.").to_string()),
    }
}

/// Goes on with a picture of one of the app's own windows. Every frame, after the windows are drawn.
pub(crate) fn serve(app: &mut SoundApp, ctx: &egui::Context) {
    // The camera buttons in the plugins' own windows.
    for at in app.player().map(soundcraft_playback::Player::pictures_asked).unwrap_or_default() {
        take(app, at);
    }
    let Some(mut taking) = app.plugin_pictures.taking.take() else { return };
    let id = window_id(taking.window);
    let Some(rect) = ctx.memory(|m| m.area_rect(id)).filter(|_| app.ui.plugin_windows.contains(&taking.window)) else { return };
    ctx.request_repaint();
    if let Some(slot) = &taking.slot {
        match slot.take() {
            None => app.plugin_pictures.taking = Some(taking),
            Some(Ok(frame)) => match cut(&frame, rect, ctx.pixels_per_point()) {
                Some(picture) => keep(app, &taking.plugin, image::DynamicImage::ImageRgba8(picture)),
                None => app.ui.say(text("Can't take a picture of this window: bring it fully onto the screen and try again.").to_string()),
            },
            Some(Err(e)) => app.ui.say(e.to_string()),
        }
        return;
    }
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, id));
    taking.passes += 1;
    if taking.passes > 2 {
        let (slot, callback) = CaptureSlot::new(ctx, ctx.viewport_id(), MOST_BYTES);
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
        taking.slot = Some(slot);
    }
    app.plugin_pictures.taking = Some(taking);
}

/// The part of a frame that a window covers.
fn cut(frame: &ColorImage, window: Rect, scale: f32) -> Option<image::RgbaImage> {
    let [width, height] = frame.size;
    let all = Rect::from_min_size(pos2(0.0, 0.0), vec2(width as f32, height as f32));
    let part = Rect::from_min_max((window.min.to_vec2() * scale).to_pos2(), (window.max.to_vec2() * scale).to_pos2()).intersect(all);
    if !part.is_positive() {
        return None;
    }
    let (x, y, w, h) = (part.min.x as usize, part.min.y as usize, part.width() as usize, part.height() as usize);
    let mut out = Vec::with_capacity(w * h * 4);
    for row in y..y + h {
        for pixel in frame.pixels.get(row * width + x..row * width + x + w)? {
            out.extend([pixel.r(), pixel.g(), pixel.b(), 255]);
        }
    }
    image::RgbaImage::from_raw(w as u32, h as u32, out)
}

/// Writes a plugin's picture and shows it from now on.
fn keep(app: &mut SoundApp, plugin: &str, picture: image::DynamicImage) {
    let picture = if picture.width() > WIDEST { picture.resize(WIDEST, WIDEST, image::imageops::FilterType::CatmullRom) } else { picture };
    let write = || -> Result<(), String> {
        let path = file(folder(app).as_deref(), plugin).ok_or("no settings folder")?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        picture.save(&path).map_err(|e| e.to_string())
    };
    match write() {
        Ok(()) => {
            app.plugin_pictures.kept.remove(plugin);
            app.ui.say(text("The plugin's picture is in the plugin browser.").to_string());
        }
        Err(e) => app.ui.say(crate::localized_format!("Can't keep the picture: {error}", error = e)),
    }
}

/// Forgets a plugin's picture and deletes its file.
pub(crate) fn remove(app: &mut SoundApp, plugin: &str) {
    if let Some(path) = file(folder(app).as_deref(), plugin) {
        let _ = std::fs::remove_file(path);
    }
    app.plugin_pictures.kept.remove(plugin);
}

pub(crate) fn has(app: &SoundApp, plugin: &str) -> bool {
    matches!(app.plugin_pictures.kept.get(plugin), Some(Some(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_cut_out_of_the_frame_and_kept_for_its_plugin() {
        let mut frame = ColorImage::filled([40, 30], egui::Color32::BLACK);
        for y in 10..20 {
            for x in 4..24 {
                frame.pixels[y * 40 + x] = egui::Color32::RED;
            }
        }
        let part = cut(&frame, Rect::from_min_max(pos2(2.0, 5.0), pos2(12.0, 10.0)), 2.0).expect("on the screen");
        assert_eq!(part.dimensions(), (20, 10));
        assert!(part.pixels().all(|p| p.0 == [255, 0, 0, 255]));
        assert!(cut(&frame, Rect::from_min_max(pos2(200.0, 5.0), pos2(212.0, 10.0)), 2.0).is_none());

        let settings = std::env::temp_dir().join(format!("orion-pictures-{}", std::process::id()));
        let mut app = SoundApp::new(soundcraft_engine::Engine::new(soundcraft_model::Session::default()), None, crate::Services::default());
        app.engine.set_settings_dir(&settings);
        let ctx = egui::Context::default();
        let pictures = folder(&app);
        let shown = |app: &mut SoundApp| kept(&mut app.plugin_pictures, pictures.as_deref(), &ctx, "clap:some/plugin");
        assert!(shown(&mut app).is_none());
        keep(&mut app, "clap:some/plugin", image::DynamicImage::ImageRgba8(part));
        assert!(shown(&mut app).is_some());
        remove(&mut app, "clap:some/plugin");
        assert!(shown(&mut app).is_none());
        let _ = std::fs::remove_dir_all(settings);
    }
}
