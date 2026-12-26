//! Window › Video (the picture at the playhead, sized to the movie's aspect, optional timecode
//! burn-in) and Window › Video Universe (the whole Video track as a strip; click to locate).

use crate::SoundApp;
use crate::theme::{mono, regular};
use crate::video_track::{MovieKey, movie_secs, online, picture_at};
use egui::{Align2, Color32, Rect, Sense, pos2, vec2};
use serde_json::json;
use soundcraft_model::{ClipContent, TrackKind};
use soundcraft_time::TimeFormat;

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    if app.ui.show_video {
        video(app, ctx);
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
            None => "opening…".into(),
        },
        None => String::new(),
    }
}

/// What the picture area shows: the frame at the playhead, or why there is none (offline, an
/// unsupported codec, a decode error).
enum Surface {
    Blank,
    Frame(egui::TextureId),
    Reason(String),
}

fn video_surface(app: &SoundApp, pic: Option<&(MovieKey, Result<String, String>, f64, f64)>, on: bool) -> Surface {
    if !on {
        return Surface::Reason(crate::localization::text("Video Track Offline").to_string());
    }
    match pic {
        None => Surface::Blank,
        Some((_, Err(why), ..)) => Surface::Reason(crate::localization::text(why).to_string()),
        Some((k, ..)) => match (app.video.current(*k), app.video.current_error(*k)) {
            (Some(tex), _) => Surface::Frame(tex.id()),
            (None, Some(e)) => Surface::Reason(crate::localization::text(e).to_string()),
            (None, None) => match app.video.info(*k) {
                Some(Err(e)) => Surface::Reason(crate::localization::text(e).to_string()),
                _ => Surface::Blank,
            },
        },
    }
}

/// The picture fitted inside `area`, keeping its aspect, centred.
fn fitted_picture(area: Rect, aspect: f32) -> Rect {
    let (mut w, mut h) = (area.width(), area.width() / aspect);
    if h > area.height() {
        h = area.height();
        w = h * aspect;
    }
    Rect::from_center_size(area.center(), vec2(w, h))
}

/// A message over the picture (offline, unsupported, an error), wrapped to the picture's width so
/// a long reason stays readable in a small window (#1756).
fn message_galley(painter: &egui::Painter, message: String, img: Rect) -> std::sync::Arc<egui::Galley> {
    painter.layout(message, regular(12.0), Color32::from_gray(170), (img.width() - 16.0).max(32.0))
}

/// The part of the picture a message may use: all of it, or what is above the burn-in's box.
fn message_area(img: Rect, burn_in: Option<Rect>) -> Rect {
    let bottom = burn_in.map_or(img.max.y, |b| b.min.y.clamp(img.min.y, img.max.y));
    Rect::from_min_max(img.min, pos2(img.max.x, bottom))
}

/// Whether a laid-out message lies inside the area it may use.
fn message_fits(text: &egui::Galley, area: Rect) -> bool {
    text.size().x <= area.width() && text.size().y <= area.height()
}

/// Where a message goes: centred on the picture, moved up as far as it takes to stay in `area`.
fn message_pos(size: egui::Vec2, img: Rect, area: Rect) -> egui::Pos2 {
    let top = (img.center().y - size.y / 2.0).min(area.max.y - size.y).max(area.min.y);
    pos2(img.center().x - size.x / 2.0, top)
}

/// The wrapped message over the picture, or `None` when the block would not fit inside `area`,
/// the part of the picture it may use (a narrow picture, as a portrait movie in a short window
/// is, or no room above the burn-in): the reason then gets its own row.
fn message_over_picture(painter: &egui::Painter, message: &str, img: Rect, area: Rect) -> Option<std::sync::Arc<egui::Galley>> {
    let text = message_galley(painter, message.to_owned(), img);
    message_fits(&text, area).then_some(text)
}

/// The timecode burned into the foot of the picture: its text, where that goes and the box behind it.
fn timecode_burn_in(painter: &egui::Painter, timecode: String, img: Rect) -> (std::sync::Arc<egui::Galley>, egui::Pos2, Rect) {
    let size = (img.height() / 12.0).clamp(10.0, 36.0);
    let galley = painter.layout_no_wrap(timecode, mono(size), Color32::WHITE);
    let at = pos2(img.center().x - galley.size().x / 2.0, img.max.y - galley.size().y - size * 0.6);
    let backing = Rect::from_min_size(at, galley.size()).expand2(vec2(6.0, 2.0));
    (galley, at, backing)
}

/// Most lines the reason's own row takes: a longer reason ends in an ellipsis, with the full
/// text on hover and in the accessibility tree, so it can't grow the window off the screen.
const REASON_ROW_LINES: usize = 3;

/// The reason's own row, wrapped to the window and cut at [`REASON_ROW_LINES`].
fn reason_row(why: &str, font: egui::FontId, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(why.to_owned(), egui::TextFormat::simple(font, color));
    job.wrap.max_rows = REASON_ROW_LINES;
    job.wrap.overflow_character = Some('…');
    job
}

/// Area left for the picture: the rest of the window, never smaller than a sliver.
fn picture_area(ui: &egui::Ui) -> egui::Vec2 {
    ui.available_rect_before_wrap().size().max(vec2(64.0, 36.0))
}

fn video(app: &mut SoundApp, ctx: &egui::Context) {
    app.video.poll(ctx);
    let pos = app.position();
    let s = app.engine.session_arc();
    let pic = picture_at(&s, pos);
    let on = online(&s);
    if on && let Some((key, Ok(path), secs, fps)) = &pic {
        app.video.request_frame(ctx, *key, path, *secs, *fps);
    }
    let aspect = pic
        .as_ref()
        .and_then(|(k, ..)| app.video.info(*k).and_then(|i| i.as_ref().ok()).map(|i| i.display_aspect() as f32))
        .or_else(|| first_movie_aspect(&s))
        .unwrap_or(16.0 / 9.0)
        .clamp(0.2, 5.0);
    let mut open = true;
    let mut burn = app.ui.video_burn_in;
    egui::Window::new(crate::localization::text("Video"))
        .id(egui::Id::unique("Video"))
        .open(&mut open)
        .default_size(vec2(480.0, 480.0 / aspect + 28.0))
        .resizable(true)
        .show(ctx, |ui| {
            let status_font = regular(10.5);
            let status_color = Color32::from_gray(150);
            // The status text's place is kept now and filled once the picture is laid out: it
            // leaves out a reason that gets its own row below.
            let status_slot = ui
                .horizontal(|ui| {
                    crate::widgets::checkbox(ui, &mut burn, crate::localization::text("Timecode burn-in"));
                    let height = ui.fonts_mut(|f| f.row_height(&status_font));
                    ui.allocate_space(vec2(ui.available_width(), height)).1
                })
                .inner;
            let surface = video_surface(app, pic.as_ref(), on);
            let timecode = burn.then(|| s.format_position(pos, TimeFormat::Timecode));
            // Whether the reason fits over the picture is decided on the area before any reason
            // row, and above the burn-in's box when the timecode is on.
            let over_picture = match &surface {
                Surface::Reason(why) => {
                    let img = fitted_picture(Rect::from_min_size(egui::Pos2::ZERO, picture_area(ui)), aspect);
                    let area = message_area(img, timecode.as_ref().map(|tc| timecode_burn_in(ui.painter(), tc.clone(), img).2));
                    message_over_picture(ui.painter(), why, img, area)
                }
                _ => None,
            };
            // A reason too big for the picture is shown whole, wrapped to the window, above it.
            // The picture then only gets smaller, so the reason wouldn't fit over it either.
            let row_reason = match &surface {
                Surface::Reason(why) if over_picture.is_none() => {
                    ui.add(egui::Label::new(reason_row(why, status_font.clone(), status_color)).wrap());
                    Some(why.as_str())
                }
                _ => None,
            };
            let (r, picture) = ui.allocate_exact_size(picture_area(ui), Sense::hover());
            let painter = ui.painter_at(r);
            painter.rect_filled(r, 0.0, Color32::BLACK);
            let img = fitted_picture(r, aspect);
            if let Surface::Frame(tex) = surface {
                painter.image(tex, img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            // Laid out before the message, which stays clear of it.
            let burn_in = timecode.map(|tc| timecode_burn_in(&painter, tc, img));
            let status = video_status_text(app, pic.as_ref());
            let in_status = |why: &str| why == crate::localization::text(&status);
            // Laid out above for this same area: no row was added when the message fits.
            if let (Some(text), Surface::Reason(why)) = (over_picture, &surface) {
                let area = message_area(img, burn_in.as_ref().map(|(_, _, backing)| *backing));
                painter.galley(message_pos(text.size(), img, area), text, Color32::from_gray(170));
                // Painted only, so given to assistive technology here, unless the status row
                // already reads the same.
                if !in_status(why) {
                    picture.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, why));
                }
            }
            if let Some((galley, at, backing)) = burn_in {
                painter.rect_filled(backing, 2.0, Color32::from_black_alpha(200));
                painter.galley(at, galley, Color32::WHITE);
            }
            let status = if row_reason.is_some_and(in_status) { String::new() } else { status };
            if !status.is_empty() && status_slot.width() > 0.0 {
                let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(status_slot).layout(egui::Layout::left_to_right(egui::Align::Center)));
                slot.add(egui::Label::new(egui::RichText::new(status).font(status_font).color(status_color)).truncate());
            }
        });
    app.ui.video_burn_in = burn;
    if !open {
        app.ui.show_video = false;
    }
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
    egui::Window::new(crate::localization::text("Video Universe"))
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
    use super::{
        fitted_picture, message_area, message_fits, message_galley, message_over_picture, message_pos, strip_position, thumb_xs, timecode_burn_in,
    };
    use soundcraft_model::TrackKind;

    /// The unsupported-codec reason, as `craft-video` words it for HEVC, fits a narrow picture.
    #[test]
    fn a_long_message_wraps_to_the_picture_width() {
        let message = "unsupported: hevc pictures are not supported yet (H.264, ProRes and Motion JPEG are)".to_string();
        let img = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(240.0, 135.0));
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            let text = message_galley(painter, message.clone(), img);
            assert!(text.size().x <= img.width(), "{} wider than {}", text.size().x, img.width());
            assert!(text.rows.len() > 1, "wrapped onto more than one line");
            assert_eq!(text.text(), message, "nothing is cut");
            assert!(message_fits(&text, img), "fits the 240 x 135 picture");
        });
        out.textures_delta.clear();
    }

    /// With burn-in on, a message stays above the timecode's box, and one with no room there is
    /// reported as not fitting even though the whole picture could hold it.
    #[test]
    fn a_wrapped_message_stays_clear_of_the_timecode() {
        let message = "unsupported: hevc pictures are not supported yet (H.264, ProRes and Motion JPEG are)".to_string();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            for (width, height, room) in [(160.0, 80.0, false), (160.0, 96.0, true), (240.0, 135.0, true)] {
                let img = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, height));
                let (.., backing) = timecode_burn_in(painter, "00:00:00:00".into(), img);
                let area = message_area(img, Some(backing));
                let text = message_galley(painter, message.clone(), img);
                assert!(message_fits(&text, img), "the whole {width} x {height} picture holds it");
                assert_eq!(message_fits(&text, area), room, "{:?} in {area:?}", text.size());
                assert_eq!(message_over_picture(painter, &message, img, area).is_some(), room, "drawn over the picture only with room");
                if room {
                    let at = message_pos(text.size(), img, area);
                    assert!(at.y >= img.min.y, "its beginning is in the picture");
                    assert!(at.y + text.size().y <= backing.min.y, "{at:?} {:?} runs under {backing:?}", text.size());
                }
            }
        });
        out.textures_delta.clear();
    }

    /// A short portrait viewport: a 9:16 movie fitted into a 200 x 40 point area is 22.5 points
    /// wide, so the wrapped reason cannot stay inside the picture and is left for its own row.
    #[test]
    fn a_message_too_big_for_a_short_portrait_picture_is_not_drawn_over_it() {
        let message = "unsupported: hevc pictures are not supported yet (H.264, ProRes and Motion JPEG are)";
        let img = fitted_picture(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 40.0)), 9.0 / 16.0);
        assert!(img.width() < 32.0, "narrower than the message's narrowest wrap: {:?}", img.size());
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(message_over_picture(ui.painter(), message, img, img).is_none(), "drawn over a {:?} picture", img.size());
        });
        out.textures_delta.clear();
    }

    /// The landscape case of #1756 still draws the reason over the picture, inside it.
    #[test]
    fn a_long_message_over_a_landscape_picture_is_drawn_inside_it() {
        let message = "unsupported: hevc pictures are not supported yet (H.264, ProRes and Motion JPEG are)";
        let img = fitted_picture(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(240.0, 400.0)), 16.0 / 9.0);
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let text = message_over_picture(ui.painter(), message, img, img).expect("fits the picture");
            assert!(text.size().x <= img.width() && text.size().y <= img.height());
        });
        out.textures_delta.clear();
    }

    /// The accessible texts equal to `reason`, and the screen, for the whole Video window in a
    /// 400 x 220 point screen showing a portrait movie whose file is offline for that reason.
    fn reason_nodes_in_a_short_portrait_window(reason: &str) -> (Vec<egui::Rect>, egui::Rect) {
        use egui_kittest::kittest::Queryable;
        use soundcraft_model::{ChannelFormat, Clip, SourceId, VideoSource};
        let mut engine = soundcraft_engine::Engine::default();
        let s = engine.session_mut();
        let t = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
        let vid = SourceId(s.alloc());
        s.videos.push(VideoSource {
            id: vid,
            name: "m.mov".into(),
            path: "/nonexistent/m.mov".into(),
            width: 1080,
            height: 1920,
            frame_rate: 24.0,
            duration: 10.0,
            codec: "hevc".into(),
            offline: Some(reason.into()),
        });
        let c = s.new_clip_id();
        soundcraft_engine::edit::place_clip(s, t, Clip::video(c, "m", vid, 0, 0, 480_000));
        let mut app = crate::SoundApp::new(engine, None, crate::Services::default());
        app.ui.show_video = true;
        let screen = egui::vec2(400.0, 220.0);
        let mut h = egui_kittest::Harness::builder().with_size(screen).build_ui_state(
            |ui, app: &mut crate::SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let shown = h.get_all_by_label(reason).map(|n| n.rect()).collect();
        (shown, egui::Rect::from_min_size(egui::Pos2::ZERO, screen))
    }

    /// A short portrait window: the reason is one accessible text, wrapped inside the screen, and
    /// not repeated in the status row.
    #[test]
    fn in_a_short_portrait_window_the_reason_is_shown_whole_outside_the_picture() {
        let (shown, screen) =
            reason_nodes_in_a_short_portrait_window("unsupported: hevc pictures are not supported yet (H.264, ProRes and Motion JPEG are)");
        assert_eq!(shown.len(), 1, "the reason once: {shown:?}");
        assert!(screen.contains_rect(shown[0]), "{:?} inside the screen {screen:?}", shown[0]);
    }

    /// A reason far longer than the row (a deep path, say) is cut short in the window but stays
    /// whole for assistive technology, and doesn't grow the window off the screen.
    #[test]
    fn a_very_long_reason_stays_on_the_screen() {
        let reason = format!("file not found: /{}", "very-long-folder-name/".repeat(120));
        let (shown, screen) = reason_nodes_in_a_short_portrait_window(&reason);
        assert_eq!(shown.len(), 1, "the reason once, whole: {shown:?}");
        assert!(screen.contains_rect(shown[0]), "{:?} inside the screen {screen:?}", shown[0]);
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
