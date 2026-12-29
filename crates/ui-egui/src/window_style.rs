//! The look every window of the app shares with the Dashboard: a dark title band with the logo and the title in it, a
//! thin edge, rounded corners and a soft shadow.

use egui::{Atom, CornerRadius, Frame, Image, Margin, Stroke, TextureHandle};

use crate::dashboard::ROUND;
use crate::theme::Tokens;

/// The logo's side in the title band, in points.
const LOGO: f32 = 22.0;

thread_local! {
    /// The logo for the window titles, made once for each context ([`prepare`]).
    static LOGO_OF: std::cell::RefCell<Option<TextureHandle>> = const { std::cell::RefCell::new(None) };
    /// Where a window comes up the first time: clear of the menus and the toolbar.
    static FIRST_AT: std::cell::Cell<egui::Pos2> = const { std::cell::Cell::new(egui::pos2(120.0, 130.0)) };
}

/// Has the windows drawn from now on show the logo as `ctx` holds it. Every frame, before any window.
pub(crate) fn prepare(ctx: &egui::Context) {
    let id = egui::Id::unique("window logo");
    let kept = ctx.data(|d| d.get_temp::<Option<TextureHandle>>(id));
    let made = kept.unwrap_or_else(|| {
        let picture = image::load_from_memory(include_bytes!("../../../assets/app-icon/orion-logo.png")).ok();
        let made = picture.map(|picture| {
            // Large enough for a screen of three pixels a point.
            let small = picture.resize_exact(66, 66, image::imageops::FilterType::CatmullRom).to_rgba8();
            let pixels = egui::ColorImage::from_rgba_unmultiplied([66, 66], small.as_raw());
            ctx.load_texture("window logo", pixels, egui::TextureOptions::LINEAR)
        });
        ctx.data_mut(|d| d.insert_temp(id, made.clone()));
        made
    });
    LOGO_OF.with_borrow_mut(|logo| *logo = made);
    let room = ctx.content_rect();
    FIRST_AT.set(room.min + egui::vec2(room.width() * 0.3, (room.height() * 0.2).max(100.0)));
}

/// The frame of a window: the Dashboard's.
pub(crate) fn frame() -> Frame {
    let t = Tokens::current();
    let shadow = egui::Shadow { offset: [0, 10], blur: 32, spread: 2, color: egui::Color32::from_black_alpha(150) };
    let edge = Stroke::new(1.0, t.border_light);
    Frame::NONE.fill(t.panel_bg2).stroke(edge).corner_radius(ROUND).inner_margin(Margin::same(10)).shadow(shadow)
}

/// A window titled `title`, in the app's look. In place of `egui::Window::new`.
pub(crate) fn window(title: impl Into<egui::RichText>) -> egui::Window<'static> {
    let t = Tokens::current();
    let title = title.into();
    let id = egui::Id::unique(Some(std::borrow::Cow::Borrowed(title.text())));
    let logo = LOGO_OF.with_borrow(|logo| logo.as_ref().map(|logo| Image::new((logo.id(), egui::Vec2::splat(LOGO)))));
    let window = match logo {
        Some(logo) => egui::Window::new((logo, Atom::from(title.font(crate::theme::bold(14.0)).color(t.text)))),
        // Before the first frame, when the app's fonts may not be there either.
        None => egui::Window::new(title),
    };
    let band = Frame::NONE.fill(t.menu_bar).corner_radius(CornerRadius::same(ROUND)).inner_margin(Margin::symmetric(10, 7));
    window.id(id).default_pos(FIRST_AT.get()).frame(frame()).title_frame(band)
}
