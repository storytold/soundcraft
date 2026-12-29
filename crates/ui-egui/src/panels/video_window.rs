//! Window › Video (the picture at the playhead, sized to the movie's aspect, optional timecode
//! burn-in; in the main window or in an OS window of its own, which can go full screen) and Window › Video Universe (the whole Video track as a strip; click to locate).

use crate::SoundApp;
use crate::theme::{mono, regular};
use crate::video_track::{MovieKey, movie_secs, online, picture_at};
use egui::{Align2, Color32, Rect, Sense, pos2, vec2};
use serde_json::json;
use soundcraft_model::{ClipContent, TrackKind};
use soundcraft_time::TimeFormat;

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    // A backend that draws every window inside the main one (the web build) has no window to give the picture and
    // none to make full screen. Settings saying otherwise (made elsewhere, or before the first frame) are put right
    // here, so that what the app reports is what is on screen.
    let embedded = ctx.embed_viewports();
    app.video_window.embedded = Some(embedded);
    if embedded && (app.ui.video_separate || app.ui.video_fullscreen) {
        app.ui.video_separate = false;
        app.ui.video_fullscreen = false;
    }
    if app.ui.show_video {
        if app.ui.video_separate {
            video_separate(app, ctx);
        } else {
            video(app, ctx);
        }
    }
    // However the separate window went away (its close box, Window › Video, back into the main window), the next
    // one opens where the last was left.
    if !(app.ui.show_video && app.ui.video_separate) {
        app.video_window.start = None;
        app.video_window.seen_fullscreen = None;
        app.video_window.on_screen = false;
    }
    if app.ui.show_video_universe {
        universe(app, ctx);
    }
}

fn video_status_text(app: &SoundApp, pic: Option<&(MovieKey, Result<String, String>, f64, f64)>) -> String {
    match pic {
        Some((_, Err(why), ..)) => why.clone(),
        Some((k, ..)) => match app.video.info(*k) {
            Some(Ok(i)) => format!("{}x{}  {:.3} fps  {}", i.width, i.height, i.frame_rate, i.codec_detail),
            Some(Err(e)) => e.clone(),
            None => crate::localization::text("opening…").into(),
        },
        None => String::new(),
    }
}

fn draw_video_surface(app: &SoundApp, painter: &egui::Painter, img: Rect, pic: Option<&(MovieKey, Result<String, String>, f64, f64)>, on: bool) {
    let msg = if !on {
        Some(crate::localization::text("Video Track Offline").to_string())
    } else {
        match pic {
            None => None,
            Some((_, Err(why), ..)) => Some(crate::localization::text(why).to_string()),
            Some((k, ..)) => match (app.video.current(*k), app.video.current_error(*k)) {
                (Some(tex), _) => {
                    painter.image(tex.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    None
                }
                (None, Some(e)) => Some(crate::localization::text(e).to_string()),
                (None, None) => match app.video.info(*k) {
                    Some(Err(e)) => Some(crate::localization::text(e).to_string()),
                    _ => None,
                },
            },
        }
    };
    if let Some(m) = msg {
        painter.text(img.center(), Align2::CENTER_CENTER, m, regular(12.0), Color32::from_gray(170));
    }
}

/// What the Video window needs while it is its own OS window (Window › Video in Separate Window).
#[derive(Debug, Default)]
pub struct SeparateState {
    /// Where the window opened, `[x, y, width, height]` in points: the place it was left in. Kept
    /// unchanged while it is open so that the builder never moves a window the user is dragging.
    start: Option<Option<[f32; 4]>>,
    /// Bring the window to the front on the next frame.
    pub(crate) focus: bool,
    /// Full screen as the OS last reported it, to tell its own change (the green button) from ours.
    seen_fullscreen: Option<bool>,
    /// This backend draws every window inside the main one, as the last frame found it: the picture cannot have an
    /// OS window of its own. `None` before the first frame.
    embedded: Option<bool>,
    /// The window was seen on a connected monitor, or brought back to one, since it opened or left full screen.
    on_screen: bool,
    /// The connected monitors ([`monitor`]), when the desktop app has just been asked for them.
    monitors: Option<Vec<Rect>>,
}

/// What to take the backend for before the first frame has asked it. The browser build is the one that draws every
/// window inside the main one, and a command can arrive before its first frame.
const EMBEDDED_UNTIL_ASKED: bool = cfg!(target_arch = "wasm32");

/// Why the picture cannot have its own window or go full screen here, or `None` where it can.
pub fn separate_unsupported(app: &SoundApp) -> Option<&'static str> {
    app.video_window
        .embedded
        .unwrap_or(EMBEDDED_UNTIL_ASKED)
        .then_some("not supported here: this build draws the Video window inside the main window and cannot open one of its own")
}

/// The picture at the playhead, with what drawing it needs.
struct Picture {
    session: std::sync::Arc<soundcraft_model::Session>,
    pos: i64,
    pic: Option<(MovieKey, Result<String, String>, f64, f64)>,
    online: bool,
    aspect: f32,
}

fn picture(app: &mut SoundApp, ctx: &egui::Context) -> Picture {
    app.video.poll(ctx);
    let pos = app.position();
    let s = app.engine.session_arc();
    let pic = picture_at(&s, pos);
    let on = online(&s);
    if on && let Some((key, Ok(path), secs, fps)) = &pic {
        app.video.request_frame(ctx, *key, path, *secs, *fps);
        if let Some(shown) = app.video.shown(*key) {
            crate::monitors::follow_video(app, key.1, (secs * fps).floor() as i64, shown);
        }
    }
    let aspect = pic
        .as_ref()
        .and_then(|(k, ..)| app.video.info(*k).and_then(|i| i.as_ref().ok()).map(|i| i.display_aspect() as f32))
        .or_else(|| first_movie_aspect(&s))
        .unwrap_or(16.0 / 9.0)
        .clamp(0.2, 5.0);
    Picture { session: s, pos, pic, online: on, aspect }
}

/// The row over the picture: burn-in, where the window lives, full screen (its own window only) and the movie's format.
fn header(app: &mut SoundApp, ui: &mut egui::Ui, p: &Picture) {
    ui.horizontal(|ui| {
        crate::widgets::checkbox(ui, &mut app.ui.video_burn_in, crate::localization::text("Timecode burn-in"));
        // Not offered where there is no window to move it to.
        if separate_unsupported(app).is_none() {
            let mut separate = app.ui.video_separate;
            let own = crate::widgets::checkbox(ui, &mut separate, crate::localization::text("Video in Separate Window"))
                .on_hover_text(crate::localization::text("Show the picture in its own window, e.g. full screen on a second monitor"));
            if own.changed() {
                set_separate(app, separate);
            }
        }
        if app.ui.video_separate && ui.button(crate::localization::text("Full Screen")).clicked() {
            app.ui.video_fullscreen = true;
        }
        let text = video_status_text(app, p.pic.as_ref());
        ui.label(egui::RichText::new(text).font(regular(10.5)).color(Color32::from_gray(150)));
    });
}

/// The picture, fitted inside what is left of `ui` at its own aspect, over black. Returns the area's response.
fn surface(app: &SoundApp, ui: &mut egui::Ui, p: &Picture, sense: Sense) -> egui::Response {
    let avail = ui.available_rect_before_wrap();
    let (r, resp) = ui.allocate_exact_size(avail.size().max(vec2(64.0, 36.0)), sense);
    // Drawn, not a widget: say what it is.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, crate::localization::text("Video")));
    let painter = ui.painter_at(r);
    painter.rect_filled(r, 0.0, Color32::BLACK);
    let size = fit(r.size(), p.aspect);
    let img = Rect::from_center_size(r.center(), size);
    draw_video_surface(app, &painter, img, p.pic.as_ref(), p.online);
    crate::monitors::draw_drops(app, &painter, img);
    if app.ui.video_burn_in {
        let tc = p.session.format_position(p.pos, TimeFormat::Timecode);
        let size = (size.y / 12.0).clamp(10.0, 36.0);
        let galley = painter.layout_no_wrap(tc, mono(size), Color32::WHITE);
        let at = pos2(img.center().x - galley.size().x / 2.0, img.max.y - galley.size().y - size * 0.6);
        painter.rect_filled(Rect::from_min_size(at, galley.size()).expand2(vec2(6.0, 2.0)), 2.0, Color32::from_black_alpha(200));
        painter.galley(at, galley, Color32::WHITE);
    }
    resp
}

/// The largest size of `aspect` (width over height) that fits inside `area`.
fn fit(area: egui::Vec2, aspect: f32) -> egui::Vec2 {
    let (w, h) = (area.x, area.x / aspect);
    if h > area.y { vec2(area.y * aspect, area.y) } else { vec2(w, h) }
}

fn video(app: &mut SoundApp, ctx: &egui::Context) {
    let p = picture(app, ctx);
    let mut open = true;
    let shown = crate::window_style::window(crate::localization::text("Video"))
        .id(egui::Id::unique("Video"))
        .open(&mut open)
        .default_size(vec2(480.0, 480.0 / p.aspect + 28.0))
        .resizable(true)
        .show(ctx, |ui| {
            header(app, ui, &p);
            surface(app, ui, &p, Sense::hover());
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    if !open {
        set_shown(app, false);
    }
}

/// Move the Video window into its own OS window or back into the main one.
pub fn set_separate(app: &mut SoundApp, on: bool) {
    app.ui.video_separate = on;
    app.video_window.focus = on;
    if on {
        app.ui.show_video = true;
    } else {
        app.ui.video_fullscreen = false;
    }
}

/// Open or close the Video window, wherever it lives. Closing it ends full screen, so that it opens as a window.
pub fn set_shown(app: &mut SoundApp, on: bool) {
    app.ui.show_video = on;
    app.video_window.focus = on && app.ui.video_separate;
    if !on {
        app.ui.video_fullscreen = false;
    }
}

/// The Video window's own commands: `window.video` opens or closes it, `window.video_separate` moves it into an OS
/// window of its own or back, and `window.video_fullscreen` fills the screen with it (in its own window, which it
/// opens). Each takes `{value?}` and answers `{value}`; without `value` it switches over. The last two are refused
/// where the picture cannot have a window of its own. `None` for any other id.
pub fn command(app: &mut SoundApp, id: &str, p: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
    let now = match id {
        "window.video" => app.ui.show_video,
        "window.video_separate" => app.ui.video_separate,
        "window.video_fullscreen" => app.ui.video_fullscreen,
        _ => return None,
    };
    let on = p.get("value").and_then(serde_json::Value::as_bool).unwrap_or(!now);
    if on
        && id != "window.video"
        && let Some(why) = separate_unsupported(app)
    {
        return Some(Err(format!("{id}: {why}")));
    }
    match id {
        "window.video" => set_shown(app, on),
        "window.video_separate" => set_separate(app, on),
        _ => {
            if on {
                set_separate(app, true);
            }
            app.ui.video_fullscreen = on;
        }
    }
    Some(Ok(json!({"value": on})))
}

/// The separate Video window was closed: the Video window is closed, and opens there again next time.
pub fn separate_closed(app: &mut SoundApp) {
    set_shown(app, false);
}

const VIDEO_VIEWPORT: &str = "soundcraft.video";
/// The separate window's size the first time, before it has been placed anywhere.
const SEPARATE_WIDTH: f32 = 960.0;

/// The Video window in its own OS window (Window › Video in Separate Window): the picture can sit on a second
/// monitor and fill it. Double-click the picture for full screen, Esc to leave it. The window's place and size
/// are remembered. Backends without multiple windows show it as a floating egui window instead.
fn video_separate(app: &mut SoundApp, ctx: &egui::Context) {
    // No OS window of its own on this backend (`show` has turned the setting off; this is the same answer should it
    // be reached anyway): asked for a viewport, egui would put an egui window in the main one, whose input, place
    // and full-screen state are the main window's. The panel is that window already.
    if ctx.embed_viewports() {
        video(app, ctx);
        return;
    }
    let start = *app.video_window.start.get_or_insert(app.ui.video_window_rect);
    let title = format!("{}  —  {}", app.engine.session().name, crate::localization::text("Video"));
    let aspect = first_movie_aspect(app.engine.session()).unwrap_or(16.0 / 9.0).clamp(0.2, 5.0);
    let mut builder = crate::os_window::builder()
        .with_title(title)
        .with_min_inner_size([160.0, 90.0])
        .with_inner_size(start.map_or([SEPARATE_WIDTH, SEPARATE_WIDTH / aspect + 28.0], |r| [r[2], r[3]]))
        .with_fullscreen(app.ui.video_fullscreen);
    if let Some([x, y, ..]) = start {
        builder = builder.with_position([x, y]);
    }
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(VIDEO_VIEWPORT), builder, |ui, class| {
        ui.set_style(ui.ctx().global_style());
        if class == egui::ViewportClass::EmbeddedWindow {
            return;
        }
        if std::mem::take(&mut app.video_window.focus) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        let (fullscreen, outer, inner, close) = ui.ctx().input(|i| {
            let v = i.viewport();
            (v.fullscreen, v.outer_rect, v.inner_rect, v.close_requested())
        });
        // Full screen entered or left from the OS (the window's own button) is followed here.
        if fullscreen.is_some() && fullscreen != app.video_window.seen_fullscreen {
            if let (Some(now), Some(_)) = (fullscreen, app.video_window.seen_fullscreen) {
                app.ui.video_fullscreen = now;
            }
            app.video_window.seen_fullscreen = fullscreen;
        }
        if app.ui.video_fullscreen && crate::framework::escape_pressed(ui.ctx()) {
            app.ui.video_fullscreen = false;
        }
        // Space, Return and the rest act on the session while the picture has the keyboard. What
        // the main window found of its own keyboard focus stays as it was: its dialogs go by that
        // to tell a key meant for another field (Enter in a search field must not confirm Strip
        // Silence), and this window has none of those fields to answer for.
        let main_focus = (app.dialogs.focus_elsewhere, app.dialogs.focus_before);
        crate::shortcuts::handle(app, ui.ctx());
        (app.dialogs.focus_elsewhere, app.dialogs.focus_before) = main_focus;
        let as_window = !app.ui.video_fullscreen && fullscreen != Some(true);
        let moved = bring_on_screen(app, ui.ctx(), as_window, outer);
        if as_window
            && !moved
            && let (Some(outer), Some(inner)) = (outer, inner)
            && let Some(rect) = remembered_rect(outer, inner)
        {
            app.ui.video_window_rect = Some(rect);
        }
        let p = picture(app, ui.ctx());
        egui::Frame::NONE.fill(Color32::BLACK).show(ui, |ui| {
            if !app.ui.video_fullscreen {
                egui::Frame::NONE.fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
                    header(app, ui, &p);
                    ui.set_min_width(ui.available_width());
                });
            }
            // Clicks only: not a Tab stop, so the picture never holds the keyboard away from the shortcuts.
            let picture = surface(app, ui, &p, Sense::CLICK);
            if picture.double_clicked() {
                app.ui.video_fullscreen = !app.ui.video_fullscreen;
            }
            // Full screen has no header, so the same choice is on the picture's own menu (secondary click).
            let mut full = app.ui.video_fullscreen;
            picture.context_menu(|ui| {
                if crate::widgets::checkbox(ui, &mut full, crate::localization::text("Full Screen")).changed() {
                    ui.close();
                }
            });
            app.ui.video_fullscreen = full;
        });
        if close {
            separate_closed(app);
        }
    });
}

/// Whether the desktop app should hand over the connected monitors ([`set_monitors`]): the separate window has just
/// opened or left full screen, and is still to be found on one of them. The Video window can't ask for them itself,
/// egui knows no more than the size of the monitor a window is on. The detached Mix window asks here too.
pub fn wants_monitors(app: &SoundApp) -> bool {
    wants_for_video(app) || crate::mix_window::place::Place::wants_monitors(app)
}

fn wants_for_video(app: &SoundApp) -> bool {
    app.ui.show_video && app.ui.video_separate && !app.ui.video_fullscreen && !app.video_window.on_screen
}

/// The connected monitors, each as [`monitor`] gives it.
pub fn set_monitors(app: &mut SoundApp, monitors: Vec<Rect>) {
    if crate::mix_window::place::Place::wants_monitors(app) {
        app.mix_place.set_monitors(&monitors);
    }
    if wants_for_video(app) {
        app.video_window.monitors = Some(monitors);
    }
}

/// The place of a monitor that winit reports at `position` with `size` and `scale`, in the units the OS places
/// windows by: points on macOS, where a pixel means a different length on each monitor, and pixels elsewhere.
pub fn monitor(position: [f32; 2], size: [f32; 2], scale: f32) -> Rect {
    let px = Rect::from_min_size(position.into(), size.into());
    if cfg!(target_os = "macos") { px / scale } else { px }
}

/// How many of those units a point of the window `v` is, so that its place can be compared with a monitor's.
pub(crate) fn placing_scale(v: &egui::ViewportInfo, zoom: f32) -> f32 {
    if cfg!(target_os = "macos") { zoom } else { zoom * v.native_pixels_per_point.unwrap_or(1.0) }
}

/// Moves the separate window beside the main one when it is on no connected monitor, and says whether it did. The
/// place it was left in can be on a monitor that is gone, or, with monitors of different scale, stand for another one
/// now, and not every OS brings such a window back. Looked at once after the window opened or left full screen, where
/// it really is and not where it was asked for: from then on it stays where the user puts it.
fn bring_on_screen(app: &mut SoundApp, ctx: &egui::Context, as_window: bool, outer: Option<Rect>) -> bool {
    let state = &mut app.video_window;
    if !as_window {
        state.on_screen = false;
        return false;
    }
    if state.on_screen {
        return false;
    }
    let Some(monitors) = state.monitors.take() else { return false };
    state.on_screen = true;
    // No place: the OS doesn't tell where windows are (Wayland), and doesn't let them be put anywhere either.
    let Some(outer) = outer else { return false };
    let zoom = ctx.zoom_factor();
    let (scale, main) = ctx.input(|i| {
        let main = i.raw.viewports.get(&egui::ViewportId::ROOT).and_then(|v| Some((v.outer_rect?.min, placing_scale(v, zoom))));
        (placing_scale(i.viewport(), zoom), main)
    });
    let beside = main.map(|(at, scale)| (at + egui::Vec2::splat(BESIDE)) * scale);
    let Some(to) = reachable_place(outer * scale, scale, &monitors, beside) else { return false };
    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(to / scale));
    true
}

/// How far right of and below the main window's corner a window that was brought back is put, in points: clear of the
/// main window's title bar, and of the menu bar on macOS.
const BESIDE: f32 = 40.0;

/// Where to move a window at `outer` whose points are `scale` units, or `None` when it can stay: enough of its title
/// bar to drag it by is on one of the `monitors`. It goes to `beside` if a monitor shows it there, else to the first one.
pub(crate) fn reachable_place(outer: Rect, scale: f32, monitors: &[Rect], beside: Option<egui::Pos2>) -> Option<egui::Pos2> {
    let reachable = |at: egui::Pos2| {
        let bar = Rect::from_min_size(at, vec2(outer.width(), 28.0 * scale));
        let enough = vec2(bar.width().min(48.0 * scale), 10.0 * scale);
        monitors.iter().any(|m| {
            let seen = m.intersect(bar);
            seen.width() >= enough.x && seen.height() >= enough.y
        })
    };
    let first = monitors.first()?.min + egui::Vec2::splat(BESIDE * scale);
    (!reachable(outer.min)).then(|| beside.filter(|at| reachable(*at)).unwrap_or(first))
}

/// What to remember of a window at `outer` whose content is `inner`: `[x, y, width, height]`, or nothing while
/// the OS reports a window with no size (minimised, or not yet on screen).
pub(crate) fn remembered_rect(outer: Rect, inner: Rect) -> Option<[f32; 4]> {
    let all = [outer.min.x, outer.min.y, inner.width(), inner.height()];
    (all.iter().all(|v| v.is_finite()) && inner.width() >= 1.0 && inner.height() >= 1.0).then_some(all)
}

/// Timeline position of strip coordinate `x` (the strip spans `left`..`left + width` and samples
/// 0..`end`), clamped to the start of the clip being drawn.
fn strip_position(x: f32, left: f32, width: f32, end: i64, clip_start: i64) -> i64 {
    (((x - left) / width * end as f32) as i64).max(clip_start)
}

fn first_movie_aspect(s: &soundcraft_model::Session) -> Option<f32> {
    s.videos.first().map(|v| v.aspect() as f32)
}

/// Most thumbnails one clip draws in the Video Universe strip: 8 pt each, so more than the
/// widest strip holds.
const MAX_UNIVERSE_THUMBS: usize = 1 << 12;

/// Left edges of the thumbnails of a clip starting at `clip_x` (each `tw` wide) that lie in
/// `shown_min..shown_max`. The index and position are worked out in `f64`: an `f32` this far from
/// the origin (a clip starting a billion points left) cannot step by a thumbnail's width.
fn thumb_xs(clip_x: f32, shown_min: f32, shown_max: f32, tw: f32) -> impl Iterator<Item = f32> {
    let (origin, tw) = (f64::from(clip_x), f64::from(tw));
    // Nothing of the clip is in view when the shown span is empty (or inverted).
    let empty = shown_max <= shown_min;
    let first = ((f64::from(shown_min) - origin) / tw).floor().max(0.0);
    let count = if empty { 0 } else { ((f64::from(shown_max) - origin) / tw - first).ceil().max(0.0) as usize };
    (0..count.min(MAX_UNIVERSE_THUMBS)).map(move |i| (origin + (first + i as f64) * tw) as f32)
}

fn universe(app: &mut SoundApp, ctx: &egui::Context) {
    app.video.poll(ctx);
    let s = app.engine.session_arc();
    let pos = app.position();
    let mut open = true;
    let mut locate = None;
    let shown = crate::window_style::window(crate::localization::text("Video Universe"))
        .id(egui::Id::unique("Video Universe"))
        .open(&mut open)
        .default_size(vec2(640.0, 90.0))
        .resizable(true)
        .show(ctx, |ui| {
            let avail = ui.available_rect_before_wrap();
            let (r, resp) = ui.allocate_exact_size(vec2(avail.width().max(120.0), 64.0), Sense::click_and_drag());
            let painter = ui.painter_at(r);
            painter.rect_filled(r, 0.0, Color32::from_rgb(14, 14, 15));
            let end = s.content_end().max(s.sample_rate.samples(10.0)).max(1);
            let x_at = |at: i64| r.min.x + r.width() * (at as f32 / end as f32);
            let on = online(&s);
            let Some(track) = s.tracks.iter().find(|t| t.kind == TrackKind::Video) else {
                painter.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    crate::localization::text("No Video track — File › Import › Video…"),
                    regular(11.0),
                    Color32::from_gray(150),
                );
                return;
            };
            let ppp = ctx.pixels_per_point();
            for c in track.clips() {
                let ClipContent::Video { source, offset } = c.content else { continue };
                let Some(v) = s.video(source) else { continue };
                let key = MovieKey::new(source, &v.path);
                let cr = Rect::from_min_max(pos2(x_at(c.start), r.min.y + 4.0), pos2(x_at(c.end()).max(x_at(c.start) + 2.0), r.max.y - 4.0));
                painter.rect_filled(cr, 0.0, Color32::from_rgb(30, 30, 34));
                if !on || v.offline.is_some() {
                    continue;
                }
                let tw = (cr.height() * v.aspect() as f32).max(8.0);
                let hpx = ((cr.height() * ppp / 16.0).ceil() * 16.0).clamp(16.0, 256.0) as u32;
                // Only the thumbnails inside the strip, counted rather than stepped: a clip starting
                // far left of it has an edge so large that adding a thumbnail's width wouldn't move it.
                let shown = cr.intersect(r);
                for x in thumb_xs(cr.min.x, shown.min.x, shown.max.x, tw) {
                    let secs = movie_secs(&s, c.start, offset, strip_position(x, r.min.x, r.width(), end, c.start)).max(0.0);
                    if let Some(tex) = app.video.thumb(ctx, key, &v.path, secs, hpx) {
                        let tr = Rect::from_min_size(pos2(x, cr.min.y), vec2(tw, cr.height()));
                        let vis = tr.intersect(cr);
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2((vis.width() / tw).clamp(0.0, 1.0), 1.0));
                        painter.image(tex.id(), vis, uv, Color32::WHITE);
                    }
                }
            }
            // The Edit window's visible range and the playhead.
            let spp = s.edit.zoom.samples_per_px.max(1e-6);
            let vs = s.edit.zoom.scroll.max(0);
            let ve = vs.saturating_add((spp * f64::from(ui.ctx().content_rect().width())) as i64);
            let view = Rect::from_min_max(pos2(x_at(vs), r.min.y + 1.0), pos2(x_at(ve).min(r.max.x), r.max.y - 1.0));
            painter.rect_stroke(view, 0.0, egui::Stroke::new(1.0, Color32::from_rgb(230, 200, 80)), egui::StrokeKind::Inside);
            let px = x_at(pos);
            painter.line_segment([pos2(px, r.min.y), pos2(px, r.max.y)], egui::Stroke::new(1.5, Color32::from_rgb(240, 240, 240)));
            if (resp.clicked() || resp.dragged())
                && let Some(p) = resp.interact_pointer_pos()
            {
                locate = Some((((p.x - r.min.x) / r.width()).clamp(0.0, 1.0) * end as f32) as i64);
            }
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    if let Some(at) = locate {
        let _ = app.run("transport.locate", json!({"at": at}));
        let _ = app.run("edit.select", json!({"start": at, "end": at}));
    }
    if !open {
        app.ui.show_video_universe = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{reachable_place, strip_position, thumb_xs};
    use egui::{Rect, pos2, vec2};

    /// A 1920 x 1080 monitor and a larger one to its left, whose places are negative.
    #[test]
    fn a_window_stays_while_its_title_bar_is_on_a_monitor() {
        let monitors = [Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 1080.0)), Rect::from_min_size(pos2(-2560.0, -300.0), vec2(2560.0, 1440.0))];
        let to = |x, y| reachable_place(Rect::from_min_size(pos2(x, y), vec2(800.0, 500.0)), 1.0, &monitors, Some(pos2(140.0, 90.0)));
        for (x, y) in [(100.0, 100.0), (-2500.0, -300.0), (1860.0, 1000.0), (-3300.0, 0.0), (-400.0, 200.0)] {
            assert_eq!(to(x, y), None, "{x}, {y}: enough of it is there to drag it by");
        }
        // Right of all, only a sliver left, below all, and its title bar above the monitor that shows the rest of it.
        for (x, y) in [(2000.0, 80.0), (1900.0, 80.0), (100.0, 1200.0), (500.0, -200.0)] {
            assert_eq!(to(x, y), Some(pos2(140.0, 90.0)), "{x}, {y}: beside the main window");
        }
    }

    #[test]
    fn a_window_without_a_main_window_to_go_to_opens_on_the_first_monitor() {
        let one = [Rect::from_min_size(pos2(0.0, 0.0), vec2(3840.0, 2160.0))];
        let gone = Rect::from_min_size(pos2(5850.0, 120.0), vec2(1600.0, 1000.0));
        assert_eq!(reachable_place(gone, 2.0, &one, None), Some(pos2(80.0, 80.0)));
        assert_eq!(reachable_place(gone, 2.0, &one, Some(pos2(-32000.0, -32000.0))), Some(pos2(80.0, 80.0)), "the main window is minimised");
        // Not knowing the monitors is no reason to move anything.
        assert_eq!(reachable_place(gone, 2.0, &[], Some(pos2(40.0, 40.0))), None);
    }

    #[test]
    fn thumbnails_of_a_clip_far_left_of_the_strip_are_evenly_spaced() {
        // 2^30 points left of the strip with 8 pt thumbnails: f32 steps of `first + i` here are 16 apart
        let xs: Vec<f32> = thumb_xs(-1_073_741_824.0, 0.0, 80.0, 8.0).collect();
        assert_eq!(xs.len(), 10);
        assert!(xs.windows(2).all(|w| w[1] - w[0] == 8.0), "{xs:?}");
        assert_eq!(xs[0], 0.0);
        // a clip inside the strip starts at its own edge
        assert_eq!(thumb_xs(10.0, 10.0, 34.0, 8.0).collect::<Vec<_>>(), vec![10.0, 18.0, 26.0]);
        // a clip ending left of the strip (the shown span is empty or inverted) draws none
        assert_eq!(thumb_xs(-10.0, 0.0, -1.0, 8.0).count(), 0);
        assert_eq!(thumb_xs(-10.0, 0.0, 0.0, 8.0).count(), 0);
    }

    // A 1024 px strip over 1_024_000 samples: 1000 samples per point, exact in f32.
    const LEFT: f32 = 100.0;
    const WIDTH: f32 = 1024.0;
    const END: i64 = 1_024_000;

    #[test]
    fn strip_position_is_the_timeline_position_for_clips_after_zero() {
        // A clip at 48_000 has its left edge at x = 148.
        assert_eq!(strip_position(148.0, LEFT, WIDTH, END, 48_000), 48_000);
        assert_eq!(strip_position(248.0, LEFT, WIDTH, END, 48_000), 148_000);
        let s = soundcraft_model::Session::default();
        let at = strip_position(148.0, LEFT, WIDTH, END, 48_000);
        assert_eq!(crate::video_track::movie_secs(&s, 48_000, 0, at), 0.0, "the clip's left edge shows the movie's first picture");
    }

    #[test]
    fn strip_position_is_unchanged_for_clips_at_or_before_zero() {
        assert_eq!(strip_position(100.0, LEFT, WIDTH, END, 0), 0);
        assert_eq!(strip_position(200.0, LEFT, WIDTH, END, 0), 100_000);
        // A clip at -48_000 starts left of the strip; positions before it clamp to its start.
        assert_eq!(strip_position(0.0, LEFT, WIDTH, END, -48_000), -48_000);
        assert_eq!(strip_position(52.0, LEFT, WIDTH, END, -48_000), -48_000);
        assert_eq!(strip_position(200.0, LEFT, WIDTH, END, -48_000), 100_000);
    }
}
