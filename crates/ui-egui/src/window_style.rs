//! The look every window of the app shares with the Dashboard: a dark title band with the title in it, a
//! thin edge, rounded corners and a soft shadow.

use egui::{CornerRadius, Frame, Margin, Stroke};

use crate::dashboard::ROUND;
use crate::theme::Tokens;

thread_local! {
    /// Whether a frame was begun, so the app's fonts are there ([`prepare`]).
    static READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where a window comes up the first time: clear of the menus and the toolbar.
    static FIRST_AT: std::cell::Cell<egui::Pos2> = const { std::cell::Cell::new(egui::pos2(120.0, 130.0)) };
}

/// Readies the look of the windows. Every frame, before any window.
pub(crate) fn prepare(ctx: &egui::Context) {
    READY.set(true);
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
    // Before the first frame the app's fonts may not be there.
    let title = if READY.get() { title.font(crate::theme::bold(14.0)).color(t.text) } else { title };
    let band = Frame::NONE.fill(t.menu_bar).corner_radius(CornerRadius::same(ROUND)).inner_margin(Margin::symmetric(10, 7));
    egui::Window::new(title).id(id).default_pos(FIRST_AT.get()).frame(frame()).title_frame(band)
}
