//! File › Dashboard: where work begins. The recent sessions, a new one, or one to open. It comes up by itself when the app
//! starts without a session, until that is switched off in it.

use crate::SoundApp;
use crate::localization::text;
use crate::theme::{self, Tokens};
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureId, Ui, pos2, vec2};

pub(crate) const ROUND: u8 = 6;
/// Text and marks on `accent_dark`, which is dark in both themes.
const ON_ACCENT: Color32 = Color32::WHITE;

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
    let size = vec2(740.0, 440.0).min(room.size() - vec2(24.0, 24.0)).max(vec2(560.0, 380.0));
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
pub(crate) fn picture(p: &Painter, name: &'static str, file: &[u8], width: f32) -> Option<TextureId> {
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

fn paint_picture(p: &Painter, name: &'static str, file: &[u8], r: Rect, tint: Color32) {
    if let Some(texture) = picture(p, name, file, r.width()) {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        p.image(texture, r, whole, tint);
    }
}

/// The drawings of the window, in lines, on a square of 24. `behind` is what they are drawn on.
pub(crate) fn draw(p: &Painter, r: Rect, icon: Icon, color: Color32, behind: Color32) {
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
            let plus = Stroke::new((1.5 * k).max(1.2), behind);
            p.line_segment([at(15.0, 18.0), at(20.0, 18.0)], plus);
            p.line_segment([at(17.5, 15.5), at(17.5, 20.5)], plus);
        }
        Icon::Note => {
            line(&[(9.0, 18.0), (9.0, 5.5), (19.0, 3.5), (19.0, 16.0)]);
            line(&[(9.0, 9.0), (19.0, 7.0)]);
            p.circle_filled(at(6.6, 18.0), 2.8 * k, color);
            p.circle_filled(at(16.6, 16.0), 2.8 * k, color);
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
pub(crate) enum Icon {
    New,
    Note,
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
pub(crate) fn button(ui: &mut Ui, r: Rect, id: &str, label: &str, free: bool) -> (Response, f32) {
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
    let p = ui.painter().clone();
    let p = if free { p } else { with_opacity(p, 0.45) };
    paint_card(&p, r, icon, [text(title), text(about)], first, lit);
    resp.clicked()
}

fn with_opacity(mut p: Painter, opacity: f32) -> Painter {
    p.multiply_opacity(opacity);
    p
}

/// A large button's or a choice's face: a drawing, a name and what it is under it, on the accent when `on`. `lit` is as
/// [`button`] gives it.
pub(crate) fn paint_card(p: &Painter, r: Rect, icon: Icon, [title, about]: [&str; 2], on: bool, lit: f32) {
    let t = Tokens::current();
    let (fill, ink, dim) = if on {
        (t.accent_dark.lerp_to_gamma(t.accent, 0.3 * lit), ON_ACCENT, ON_ACCENT)
    } else {
        (t.button.lerp_to_gamma(t.button_hi, lit), t.text, t.text_dim)
    };
    p.rect(r, 4.0, fill, Stroke::new(1.0, t.button_border), StrokeKind::Inside);
    let side = (r.height() * 0.52).min(30.0);
    draw(p, Rect::from_center_size(pos2(r.min.x + 36.0, r.center().y), vec2(side, side)), icon, ink, fill);
    let x = r.min.x + 70.0;
    let width = r.max.x - x - 8.0;
    let (size, up, down) = if r.height() > 50.0 { (15.0, 9.0, 11.0) } else { (13.5, 8.0, 9.0) };
    words(p, pos2(x, r.center().y - up), width, title, theme::bold(size), ink);
    words(p, pos2(x, r.center().y + down), width, about, theme::regular(11.5), dim);
}

/// The band of a dialog that looks like the Dashboard: the logo, the name and the dialog's `title`. Gives where the cross
/// goes that closes the dialog, which is for the dialog to draw.
pub(crate) fn title_band(p: &Painter, band: Rect, title: &str) -> Rect {
    let t = Tokens::current();
    p.rect_filled(band, CornerRadius { nw: ROUND, ne: ROUND, sw: 0, se: 0 }, t.menu_bar);
    p.hline(band.x_range(), band.max.y, Stroke::new(1.0, t.border));
    let end = brand(p, band);
    p.vline(end + 22.0, band.center().y - 20.0..=band.center().y + 20.0, Stroke::new(1.0, t.border_light));
    p.text(pos2(end + 44.0, band.center().y), egui::Align2::LEFT_CENTER, title, theme::bold(18.0), t.text);
    Rect::from_center_size(pos2(band.max.x - 20.0, band.min.y + 19.0), vec2(26.0, 26.0))
}

/// The cross in `r`, `lit` as [`button`] gives it.
pub(crate) fn cross(p: &Painter, r: Rect, lit: f32) {
    let t = Tokens::current();
    p.rect_filled(r, 4.0, t.button.gamma_multiply(lit));
    draw(p, r.shrink(6.0), Icon::Close, t.text, t.menu_bar);
}

/// The logo and the name at the start of the band `r`; gives where they end.
pub(crate) fn brand(p: &Painter, r: Rect) -> f32 {
    let logo = Rect::from_center_size(pos2(r.min.x + 58.0, r.center().y), vec2(76.0 * 513.0 / 505.0, 76.0));
    paint_picture(p, "logo", include_bytes!("../../../assets/app-icon/orion-logo.png"), logo, Color32::WHITE);
    let name = Rect::from_center_size(pos2(logo.max.x + 96.0, r.center().y), vec2(148.0, 148.0 * 106.0 / 358.0));
    paint_picture(p, "name", include_bytes!("../../../assets/dashboard/name.png"), name, Tokens::current().text);
    name.max.x
}

/// A recent session: its name, and under it the folder it is in.
fn recent(ui: &mut Ui, path: &str, there: bool, free: bool) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
    let name = crate::recent::label(path);
    let name = if there { name } else { crate::localized_format!("{}  (missing)", name) };
    let (resp, lit) = button(ui, r, path, &name, there && free);
    let p = &ui.painter().clone();
    let t = Tokens::current();
    p.rect_filled(r, 3.0, t.row_selected.gamma_multiply(lit));
    let (first, second) = if there { (t.text, t.text_dim) } else { (t.text_dim, t.text_dim) };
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
    let t = Tokens::current();
    let p = ui.painter().clone();
    let title = Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 32.0));
    draw(&p, Rect::from_center_size(pos2(title.min.x + 18.0, title.center().y), vec2(23.0, 23.0)), Icon::Clock, t.text, t.panel_bg);
    words(&p, pos2(title.min.x + 42.0, title.center().y), title.width() - 180.0, text("Recent sessions"), theme::bold(15.0), t.text);
    let any = !app.ui.recent_sessions.is_empty();
    let galley = p.layout_no_wrap(text("Clear All").to_owned(), theme::regular(12.5), t.text);
    let clear = Rect::from_min_max(pos2(title.max.x - galley.size().x - 40.0, title.min.y + 3.0), pos2(title.max.x, title.max.y - 3.0));
    let (resp, lit) = button(ui, clear, "Clear All", text("Clear Recent"), any);
    let ink = if any { t.text_dim.lerp_to_gamma(t.text, lit) } else { t.text_dim.gamma_multiply(0.6) };
    p.galley_with_override_text_color(pos2(clear.min.x + 8.0, clear.center().y - galley.size().y * 0.5), galley, ink);
    draw(&p, Rect::from_center_size(pos2(clear.max.x - 15.0, clear.center().y), vec2(17.0, 17.0)), Icon::Trash, ink, t.panel_bg);
    if resp.on_hover_text(text("Clear Recent")).clicked() {
        chosen = Some(Chosen::Clear);
    }
    p.hline(r.x_range(), title.max.y + 4.0, Stroke::new(1.0, t.border_light));
    let list = Rect::from_min_max(pos2(r.min.x, title.max.y + 12.0), r.max);
    p.rect(list, 4.0, t.playlist_bg, Stroke::new(1.0, t.border), StrokeKind::Inside);
    if !any {
        let resp = ui.put(list, egui::Label::new(RichText::new(text("No Recent Sessions")).size(14.0).color(t.text_dim)).selectable(false));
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

/// The band with the logo, the name and the cross that closes the window, and what is painted behind the rest.
fn backdrop(ui: &mut Ui, r: Rect, header: Rect, left: Rect, footer: Rect) -> bool {
    let t = Tokens::current();
    let p = ui.painter().clone();
    p.rect_filled(r, ROUND, t.panel_bg);
    p.rect_filled(header, CornerRadius { nw: ROUND, ne: ROUND, sw: 0, se: 0 }, t.menu_bar);
    p.rect_filled(footer, CornerRadius { nw: 0, ne: 0, sw: ROUND, se: ROUND }, t.toolbar_bg);
    let line = Stroke::new(1.0, t.border);
    p.hline(r.x_range(), header.max.y, line);
    p.hline(r.x_range(), footer.min.y, line);
    p.vline(left.max.x, left.y_range().shrink(12.0), Stroke::new(1.0, t.border_light));
    p.rect_stroke(r, ROUND, Stroke::new(1.0, t.border_light), StrokeKind::Inside);
    brand(&p, header);
    let at = Rect::from_center_size(pos2(header.max.x - 21.0, header.min.y + 20.0), vec2(26.0, 26.0));
    let (resp, lit) = button(ui, at, "cross", text("Close"), true);
    cross(&p, at, lit);
    resp.clicked()
}

/// The box that says whether the window comes up by itself, filled when it does.
fn at_startup(ui: &mut Ui, footer: Rect, on: &mut bool) {
    let t = Tokens::current();
    let label = text("Show at startup");
    let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::regular(13.0), t.text);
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
    let edge = if lit { t.text_dim } else { t.button_border };
    p.rect(mark, 3.0, if *on { t.accent_dark } else { t.button }, Stroke::new(1.0, edge), StrokeKind::Inside);
    if *on {
        let at = |x: f32, y: f32| mark.min + vec2(x, y);
        p.add(egui::Shape::line(vec![at(4.5, 9.5), at(7.8, 12.8), at(13.8, 5.6)], Stroke::new(2.0, ON_ACCENT)));
    }
    p.galley(pos2(mark.max.x + 10.0, footer.center().y - galley.size().y * 0.5), galley, t.text);
}

/// The two buttons that close the window are apart: the cross in the band, and the one at the foot.
fn body(app: &mut SoundApp, ui: &mut Ui, size: egui::Vec2) -> Option<Chosen> {
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    let free = !app.engine.blocked_while_recording("session.open");
    let header = Rect::from_min_size(r.min, vec2(r.width(), 96.0));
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
    let (p, t) = (ui.painter(), Tokens::current());
    p.rect(close, 4.0, t.button.lerp_to_gamma(t.button_hi, lit), Stroke::new(1.0, t.button_border), StrokeKind::Inside);
    p.text(close.center(), egui::Align2::CENTER_CENTER, text("Close"), theme::regular(13.0), t.text);
    if resp.clicked() { Some(Chosen::Nothing) } else { chosen }
}
