//! File › Dashboard: where work begins. The recent sessions, a new one, or one to open. It comes up by itself when the app
//! starts without a session, until that is switched off in it.

use crate::SoundApp;
use crate::localization::text;
use crate::theme;
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureId, Ui, pos2, vec2};

const ROUND: u8 = 10;
const BACK: Color32 = Color32::from_rgb(13, 17, 27);
const FOOT: Color32 = Color32::from_rgb(15, 21, 34);
const EDGE: Color32 = Color32::from_rgb(58, 84, 134);
const WELL: Color32 = Color32::from_rgb(10, 13, 21);
const WELL_EDGE: Color32 = Color32::from_rgb(34, 43, 62);
const KEY: Color32 = Color32::from_rgb(29, 34, 48);
const KEY_LIT: Color32 = Color32::from_rgb(38, 46, 66);
const KEY_EDGE: Color32 = Color32::from_rgb(70, 78, 102);
const PRIMARY: Color32 = Color32::from_rgb(17, 62, 133);
const PRIMARY_LIT: Color32 = Color32::from_rgb(22, 76, 160);
const ACCENT: Color32 = Color32::from_rgb(74, 158, 240);
const LINK: Color32 = Color32::from_rgb(96, 172, 246);
const TEXT: Color32 = Color32::from_rgb(236, 240, 248);
const TEXT_ON_PRIMARY: Color32 = Color32::from_rgb(190, 212, 244);
const TEXT_DIM: Color32 = Color32::from_rgb(146, 154, 174);

/// What was chosen, done once the window is drawn.
enum Chosen {
    New,
    Open,
    Recent(String),
    Clear,
    /// The window is closed.
    Nothing,
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_dashboard;
    if !open {
        return;
    }
    let mut chosen = None;
    let room = ctx.content_rect();
    let size = vec2(760.0, 478.0).min(room.size() - vec2(24.0, 24.0)).max(vec2(560.0, 380.0));
    let shadow = egui::Shadow { offset: [0, 10], blur: 32, spread: 2, color: Color32::from_black_alpha(150) };
    let frame = egui::Frame::NONE.corner_radius(ROUND).shadow(shadow);
    let window = egui::Window::new(text("Dashboard")).id(egui::Id::unique("Dashboard")).title_bar(false).frame(frame);
    let shown = window.default_pos(room.center() - size * 0.5).resizable(false).show(ctx, |ui| chosen = body(app, ui, size));
    if let Some(shown) = &shown {
        // It has no title bar to say what it is.
        let _ = ctx.accesskit_node_builder(shown.response.id, |node| node.set_label(text("Dashboard")));
    }
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_dashboard = open && matches!(chosen, None | Some(Chosen::Clear));
    match chosen {
        None | Some(Chosen::Nothing) => {}
        Some(Chosen::New) => crate::menus::invoke_menu(app, "session.new", "File > New..."),
        Some(Chosen::Open) => crate::menus::invoke_menu(app, "session.open", "File > Open > Session..."),
        Some(Chosen::Recent(path)) => crate::recent::open_session(app, &path),
        Some(Chosen::Clear) => crate::recent::clear(app),
    }
}

/// The picture `width` points wide, at the screen's own resolution, made once for each width.
fn picture(p: &Painter, name: &'static str, file: &[u8], width: f32) -> Option<TextureId> {
    let px = (width * p.pixels_per_point()).round().clamp(1.0, 4096.0) as u32;
    let id = egui::Id::unique(("dashboard picture", name, px));
    if let Some(made) = p.ctx().data(|d| d.get_temp::<Option<TextureHandle>>(id)) {
        return made.map(|t| t.id());
    }
    let made = image::load_from_memory(file).ok().map(|img| {
        let img = img.to_rgba8();
        let height = (img.height() * px).div_ceil(img.width()).max(1);
        let img = image::imageops::resize(&img, px, height, image::imageops::FilterType::CatmullRom);
        let img = egui::ColorImage::from_rgba_unmultiplied([px as usize, height as usize], img.as_raw());
        p.ctx().load_texture(name, img, egui::TextureOptions::LINEAR)
    });
    let found = made.as_ref().map(TextureHandle::id);
    p.ctx().data_mut(|d| d.insert_temp(id, made));
    found
}

fn paint_picture(p: &Painter, name: &'static str, file: &[u8], r: Rect, corners: CornerRadius) {
    if let Some(texture) = picture(p, name, file, r.width()) {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        p.add(egui::epaint::RectShape::filled(r, corners, Color32::WHITE).with_texture(texture, whole));
    }
}

/// The drawings of the window, in lines, on a square of 24.
fn draw(p: &Painter, r: Rect, icon: Icon, color: Color32) {
    let k = r.width() / 24.0;
    let at = |x: f32, y: f32| r.min + vec2(x, y) * k;
    let stroke = Stroke::new((1.6 * k).max(1.2), color);
    let line = |points: &[(f32, f32)]| {
        p.add(egui::Shape::line(points.iter().map(|(x, y)| at(*x, *y)).collect(), stroke));
    };
    match icon {
        Icon::New => {
            line(&[(11.0, 21.0), (5.0, 21.0), (4.0, 20.0), (4.0, 4.0), (5.0, 3.0), (13.0, 3.0), (18.0, 8.0), (18.0, 11.5)]);
            line(&[(13.0, 3.0), (13.0, 8.0), (18.0, 8.0)]);
            p.circle_filled(at(17.5, 18.0), 4.8 * k, color);
            let plus = Stroke::new((1.5 * k).max(1.2), PRIMARY);
            p.line_segment([at(15.0, 18.0), at(20.0, 18.0)], plus);
            p.line_segment([at(17.5, 15.5), at(17.5, 20.5)], plus);
        }
        Icon::Folder => {
            line(&[(3.0, 9.0), (3.0, 5.0), (4.0, 4.0), (9.0, 4.0), (11.0, 6.5), (19.0, 6.5), (20.0, 7.5), (20.0, 9.0)]);
            p.rect_stroke(Rect::from_min_max(at(3.0, 9.0), at(21.0, 20.0)), 1.5 * k, stroke, StrokeKind::Middle);
        }
        Icon::Clock => {
            p.circle_stroke(at(12.0, 12.0), 9.0 * k, stroke);
            line(&[(12.0, 6.5), (12.0, 12.0), (15.5, 14.0)]);
        }
        Icon::Trash => {
            line(&[(4.0, 6.5), (20.0, 6.5)]);
            line(&[(9.0, 6.5), (9.0, 3.5), (15.0, 3.5), (15.0, 6.5)]);
            line(&[(6.0, 6.5), (6.8, 20.5), (17.2, 20.5), (18.0, 6.5)]);
            line(&[(10.0, 10.0), (10.0, 17.0)]);
            line(&[(14.0, 10.0), (14.0, 17.0)]);
        }
        Icon::Close => {
            line(&[(5.0, 5.0), (19.0, 19.0)]);
            line(&[(19.0, 5.0), (5.0, 19.0)]);
        }
    }
}

#[derive(Clone, Copy)]
enum Icon {
    New,
    Folder,
    Clock,
    Trash,
    Close,
}

/// One line of `words` that ends in "…" where it doesn't fit in `width`, its middle at the height of `at`.
fn words(p: &Painter, at: Pos2, width: f32, words: &str, font: egui::FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(words.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    let galley = p.layout_job(job);
    p.galley(pos2(at.x, at.y - galley.size().y * 0.5), galley, color);
}

/// A button at `r` that `label` names, and how brightly it is lit: 0 at rest, 1 under the pointer or with the keyboard.
fn button(ui: &mut Ui, r: Rect, id: &str, label: &str, free: bool) -> (Response, f32) {
    let ui = &mut ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(r));
    if !free {
        ui.disable();
    }
    let resp = ui.allocate_rect(r, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, free, label));
    let lit = free && (resp.hovered() || resp.has_focus());
    let lit = ui.ctx().animate_bool_with_time(resp.id.with("lit"), lit, 0.12);
    (resp, lit)
}

/// One of the two large buttons. The `first` is the one that most will want.
fn action(ui: &mut Ui, r: Rect, icon: Icon, [title, about]: [&'static str; 2], first: bool, free: bool) -> bool {
    let (resp, lit) = button(ui, r, title, text(title), free);
    let p = &ui.painter().clone();
    let fade = |c: Color32| if free { c } else { c.gamma_multiply(0.45) };
    let (fill, edge) = if first {
        (PRIMARY.lerp_to_gamma(PRIMARY_LIT, lit), ACCENT.lerp_to_gamma(Color32::WHITE, 0.25 * lit))
    } else {
        (KEY.lerp_to_gamma(KEY_LIT, lit), KEY_EDGE.lerp_to_gamma(ACCENT, lit))
    };
    if first && free {
        let glow = egui::Shadow { offset: [0, 0], blur: 10, spread: 0, color: ACCENT.gamma_multiply(0.30 + 0.15 * lit) };
        p.add(glow.as_shape(r, 7));
    }
    p.rect(r, 7.0, fade(fill), Stroke::new(1.0, fade(edge)), StrokeKind::Inside);
    draw(p, Rect::from_center_size(pos2(r.min.x + 36.0, r.center().y), vec2(30.0, 30.0)), icon, fade(TEXT));
    let x = r.min.x + 70.0;
    let width = r.max.x - x - 8.0;
    words(p, pos2(x, r.center().y - 9.0), width, text(title), theme::bold(15.0), fade(TEXT));
    words(p, pos2(x, r.center().y + 11.0), width, text(about), theme::regular(11.5), fade(if first { TEXT_ON_PRIMARY } else { TEXT_DIM }));
    resp.clicked()
}

/// A recent session: its name, and under it the folder it is in.
fn recent(ui: &mut Ui, path: &str, there: bool, free: bool) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
    let name = crate::recent::label(path);
    let name = if there { name } else { crate::localized_format!("{}  (missing)", name) };
    let (resp, lit) = button(ui, r, path, &name, there && free);
    let p = &ui.painter().clone();
    p.rect_filled(r, 5.0, ACCENT.gamma_multiply(0.16 * lit));
    let (first, second) = if there { (TEXT, TEXT_DIM) } else { (TEXT_DIM, TEXT_DIM) };
    let file = std::path::Path::new(path);
    let title = if there { file.file_stem().and_then(std::ffi::OsStr::to_str).unwrap_or(path) } else { &name };
    let folder = file.parent().and_then(std::path::Path::to_str).unwrap_or_default();
    words(p, pos2(r.min.x + 12.0, r.min.y + 14.0), r.width() - 24.0, title, theme::regular(13.5), first);
    words(p, pos2(r.min.x + 12.0, r.min.y + 30.0), r.width() - 24.0, folder, theme::regular(11.0), second);
    resp.on_disabled_hover_text(path).clicked()
}

/// The list of the recent sessions, under its title.
fn recents(app: &mut SoundApp, ui: &mut Ui, r: Rect, free: bool) -> Option<Chosen> {
    let mut chosen = None;
    let p = ui.painter().clone();
    let title = Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 32.0));
    draw(&p, Rect::from_center_size(pos2(title.min.x + 18.0, title.center().y), vec2(23.0, 23.0)), Icon::Clock, TEXT);
    words(&p, pos2(title.min.x + 42.0, title.center().y), title.width() - 180.0, text("Recent sessions"), theme::bold(15.0), TEXT);
    let any = !app.ui.recent_sessions.is_empty();
    let galley = p.layout_no_wrap(text("Clear All").to_owned(), theme::regular(12.5), LINK);
    let clear = Rect::from_min_max(pos2(title.max.x - galley.size().x - 40.0, title.min.y + 3.0), pos2(title.max.x, title.max.y - 3.0));
    let (resp, lit) = button(ui, clear, "Clear All", text("Clear Recent"), any);
    let ink = if any { LINK.lerp_to_gamma(Color32::WHITE, 0.5 * lit) } else { TEXT_DIM.gamma_multiply(0.7) };
    p.galley_with_override_text_color(pos2(clear.min.x + 8.0, clear.center().y - galley.size().y * 0.5), galley, ink);
    draw(&p, Rect::from_center_size(pos2(clear.max.x - 15.0, clear.center().y), vec2(17.0, 17.0)), Icon::Trash, ink);
    if resp.on_hover_text(text("Clear Recent")).clicked() {
        chosen = Some(Chosen::Clear);
    }
    p.hline(r.x_range(), title.max.y + 4.0, Stroke::new(1.0, ACCENT.gamma_multiply(0.6)));
    let list = Rect::from_min_max(pos2(r.min.x, title.max.y + 12.0), r.max);
    p.rect(list, 6.0, WELL, Stroke::new(1.0, WELL_EDGE), StrokeKind::Inside);
    if !any {
        let resp = ui.put(list, egui::Label::new(RichText::new(text("No Recent Sessions")).size(14.0).color(TEXT_DIM)).selectable(false));
        resp.on_hover_cursor(egui::CursorIcon::Default);
        return chosen;
    }
    let there = app.recent_exists();
    let inside = &mut ui.new_child(egui::UiBuilder::new().id_salt("recent sessions").max_rect(list.shrink(5.0)));
    inside.spacing_mut().item_spacing.y = 2.0;
    egui::ScrollArea::vertical().auto_shrink(false).show(inside, |ui| {
        for (path, there) in app.ui.recent_sessions.iter().zip(there) {
            if recent(ui, path, there, free) {
                chosen = Some(Chosen::Recent(path.clone()));
            }
        }
    });
    chosen
}

/// The banner with the logo and the close button, and what is painted behind the rest.
fn backdrop(ui: &mut Ui, r: Rect, header: Rect, left: Rect, footer: Rect) -> bool {
    let p = ui.painter().clone();
    let top = CornerRadius { nw: ROUND, ne: ROUND, sw: 0, se: 0 };
    p.rect_filled(r, ROUND, BACK);
    paint_picture(&p, "header", include_bytes!("../../../assets/dashboard/header.png"), header, top);
    let waves = Rect::from_min_max(pos2(left.min.x, left.max.y - left.width() * 0.5), left.max);
    paint_picture(&p, "waves", include_bytes!("../../../assets/dashboard/waves.png"), waves, CornerRadius::ZERO);
    p.rect_filled(footer, CornerRadius { nw: 0, ne: 0, sw: ROUND, se: ROUND }, FOOT);
    p.hline(r.x_range(), header.max.y, Stroke::new(1.0, ACCENT.gamma_multiply(0.8)));
    p.hline(r.x_range(), footer.min.y, Stroke::new(1.0, EDGE));
    p.vline(left.max.x, left.y_range().shrink(12.0), Stroke::new(1.0, WELL_EDGE));
    p.rect_stroke(r, ROUND, Stroke::new(1.0, EDGE), StrokeKind::Inside);
    let cross = Rect::from_center_size(pos2(header.max.x - 21.0, header.min.y + 20.0), vec2(26.0, 26.0));
    let (resp, lit) = button(ui, cross, "cross", text("Close"), true);
    p.rect_filled(cross, 5.0, Color32::from_white_alpha((36.0 * lit) as u8));
    draw(&p, cross.shrink(6.0), Icon::Close, TEXT);
    resp.clicked()
}

/// The box that says whether the window comes up by itself, blue when it does.
fn at_startup(ui: &mut Ui, footer: Rect, on: &mut bool) {
    let label = text("Show at startup");
    let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::regular(13.0), TEXT);
    let mark = Rect::from_center_size(pos2(footer.min.x + 27.0, footer.center().y), vec2(18.0, 18.0));
    let r = Rect::from_min_max(mark.min - vec2(4.0, 4.0), pos2(mark.max.x + 16.0 + galley.size().x, mark.max.y + 4.0));
    let mut resp = ui.allocate_rect(r, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
    let lit = resp.hovered() || resp.has_focus();
    let p = ui.painter();
    let edge = if lit {
        LINK
    } else if *on {
        ACCENT
    } else {
        KEY_EDGE
    };
    p.rect(mark, 4.0, if *on { PRIMARY_LIT } else { KEY }, Stroke::new(1.0, edge), StrokeKind::Inside);
    if *on {
        let at = |x: f32, y: f32| mark.min + vec2(x, y);
        p.add(egui::Shape::line(vec![at(4.5, 9.5), at(7.8, 12.8), at(13.8, 5.6)], Stroke::new(2.0, TEXT)));
    }
    p.galley(pos2(mark.max.x + 10.0, footer.center().y - galley.size().y * 0.5), galley, TEXT);
}

/// The two buttons that close the window are apart: the cross in the banner, and the one at the foot.
fn body(app: &mut SoundApp, ui: &mut Ui, size: egui::Vec2) -> Option<Chosen> {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let free = !app.engine.blocked_while_recording("session.open");
    // The banner keeps its picture's proportions.
    let header = Rect::from_min_size(r.min, vec2(r.width(), (r.width() * 222.0 / 1492.0).round()));
    let footer = Rect::from_min_max(pos2(r.min.x, r.max.y - 50.0), r.max);
    let left = Rect::from_min_max(header.left_bottom(), pos2(r.min.x + (r.width() * 0.37).round(), footer.min.y));
    let mut chosen = backdrop(ui, r, header, left, footer).then_some(Chosen::Nothing);
    let key = Rect::from_min_size(left.min + vec2(14.0, 16.0), vec2(left.width() - 28.0, 58.0));
    if action(ui, key, Icon::New, ["New Session...", "Create a new session"], true, free) {
        chosen = Some(Chosen::New);
    }
    if action(ui, key.translate(vec2(0.0, 70.0)), Icon::Folder, ["Open Session...", "Browse your files"], false, free) {
        chosen = Some(Chosen::Open);
    }
    let right = Rect::from_min_max(pos2(left.max.x + 14.0, left.min.y + 12.0), pos2(r.max.x - 14.0, footer.min.y - 14.0));
    chosen = recents(app, ui, right, free).or(chosen);

    at_startup(ui, footer, &mut app.ui.dashboard_at_start);
    let close = Rect::from_min_max(pos2(footer.max.x - 106.0, footer.min.y + 10.0), pos2(footer.max.x - 14.0, footer.max.y - 10.0));
    let (resp, lit) = button(ui, close, "close", text("Close"), true);
    let p = ui.painter();
    p.rect(close, 6.0, KEY.lerp_to_gamma(KEY_LIT, lit), Stroke::new(1.0, KEY_EDGE.lerp_to_gamma(ACCENT, lit)), StrokeKind::Inside);
    p.text(close.center(), egui::Align2::CENTER_CENTER, text("Close"), theme::regular(13.0), TEXT);
    if resp.clicked() { Some(Chosen::Nothing) } else { chosen }
}
