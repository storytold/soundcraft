//! Dialogs in OS windows of their own on macOS, as the platform's dialogs are: a modal one blocks the app's other
//! windows (`FrameInput::app_modal`), and its window takes the size of its content. Elsewhere, and where viewports are
//! embedded (the web, tests), a dialog is the egui window it always was.

use egui::{Context, Id, Pos2, Rect, Ui, Vec2, ViewportCommand, ViewportId, vec2};

/// Control gestures and captures both use the main viewport. Keep every dialog there while either channel runs.
#[cfg(target_os = "macos")]
pub(crate) fn follow_control(app: &crate::SoundApp, ctx: &Context) {
    let hosted = app.control_rx.is_some() || app.agents().is_some_and(|agents| agents.status().port.is_some());
    ctx.data_mut(|data| data.insert_temp(Id::unique("soundcraft.os_dialog.hosted"), hosted));
}

/// Whether dialogs open in OS windows of their own.
pub(crate) fn native(ctx: &Context) -> bool {
    cfg!(target_os = "macos")
        && !ctx.embed_viewports()
        && !ctx.data(|data| data.get_temp::<bool>(Id::unique("soundcraft.os_dialog.hosted"))).unwrap_or(false)
}

/// The window of the modal dialog shown in the last pass, for the next frame's `FrameInput::app_modal`.
fn modal_key() -> Id {
    Id::unique("soundcraft.os_dialog.modal")
}

/// The window of the modal dialog shown in the last pass: the app's other windows wait for it. A frame that runs no pass
/// (a minimised window's logic tick) keeps it.
pub(crate) fn take_modal(ctx: &Context) -> Option<ViewportId> {
    let pass = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    ctx.data(|data| data.get_temp::<(ViewportId, u64)>(modal_key())).filter(|(_, shown)| shown + 1 >= pass).map(|(viewport, _)| viewport)
}

/// While a modal dialog is up, the main window's title bar buttons are off and it is not resizable, as under the
/// platform's own app-modal windows: its title bar would otherwise still minimise or zoom it (AppKit zooms a resizable
/// window on a title bar double-click even with its zoom button off). Sent once per change.
pub(crate) fn block_main_window(ctx: &Context, blocked: bool) {
    let key = main_blocked_key();
    if ctx.data(|data| data.get_temp::<bool>(key)).unwrap_or(false) == blocked {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(key, blocked));
    let buttons = ViewportCommand::EnableButtons { close: !blocked, minimized: !blocked, maximize: !blocked };
    ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Resizable(!blocked));
    ctx.send_viewport_cmd_to(ViewportId::ROOT, buttons);
}

fn main_blocked_key() -> Id {
    Id::unique("soundcraft.os_dialog.main_blocked")
}

/// Whether a modal dialog blocks the main window (`block_main_window`): the app keeps it from being moved too, which
/// needs its native window.
pub fn main_window_blocked(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(main_blocked_key())).unwrap_or(false)
}

fn in_front_key() -> Id {
    Id::unique("soundcraft.os_dialog.in_front")
}

/// Notes that windows over the main window are drawn in this pass (the native plugin windows): a tool window that opens
/// where one stands must not open underneath it.
pub(crate) fn note_windows_in_front(ctx: &Context) {
    let pass = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    ctx.data_mut(|data| data.insert_temp(in_front_key(), pass));
}

fn windows_in_front(ctx: &Context) -> bool {
    let pass = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    ctx.data(|data| data.get_temp::<u64>(in_front_key())).is_some_and(|noted| noted + 1 >= pass)
}

/// Notes `viewport` as the modal dialog's window in this pass.
fn note_modal(ctx: &Context, viewport: ViewportId) {
    let pass = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    ctx.data_mut(|data| data.insert_temp(modal_key(), (viewport, pass)));
}

/// Where a dialog's window is and how large, kept while it is open.
#[derive(Clone, Copy)]
struct Placement {
    position: Pos2,
    size: Vec2,
    /// The interface zoom `position` and `size` are in: a new zoom gives the same points another size on screen.
    zoom: f32,
}

/// How large a dialog's OS window is.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Size {
    /// As large as its content; not resizable.
    Content,
    /// Opens at the first size; the user resizes it either way, down to the second.
    Free(Vec2, Vec2),
    /// Opens at this size; the user resizes only its height.
    Height(Vec2),
}

/// Shows a dialog: `window` where dialogs are egui windows, otherwise an OS window titled `title` (the source string,
/// translated here; the window stays the same one in any language), in front of the main window, sized as `size` says. Returns whether the OS
/// window was asked to close (its close button), which the dialog takes as Cancel or Close. `body` reads its keys from
/// the window it is in; egui may draw it more than once a frame.
pub(crate) fn show(ctx: &Context, window: egui::Window<'_>, title: &str, modal: bool, size: Size, mut body: impl FnMut(&mut Ui)) -> bool {
    if !native(ctx) {
        window.show(ctx, body);
        return false;
    }
    let viewport = ViewportId::from_hash_of(("soundcraft.dialog", title));
    let appearance = title == "Appearance";
    let pinned = appearance && ctx.data(|d| d.get_temp::<bool>(Id::unique("appearance-pinned")).unwrap_or(false));
    let title = crate::localization::text(title);
    if modal {
        note_modal(ctx, viewport);
    }
    let key = Id::unique(viewport);
    // A window that is not open yet is placed anew, over the middle of the main window, as its egui window was.
    let open = ctx.input(|input| input.raw.viewports.contains_key(&viewport));
    let placement = ctx.data(|data| data.get_temp::<Placement>(key)).filter(|_| open).unwrap_or_else(|| {
        let size = match size {
            Size::Content => vec2(420.0, 180.0),
            Size::Free(size, _) | Size::Height(size) => size,
        };
        let main = ctx.input_for(ViewportId::ROOT, |input| input.viewport().outer_rect).unwrap_or(Rect::ZERO);
        Placement { position: main.center() - size / 2.0 - vec2(0.0, 80.0), size, zoom: ctx.zoom_factor() }
    });
    let mut builder = crate::os_window::builder().with_title(title);
    // Placed once, when it opens: an open window's place and size are the user's, and the last pass's size set again
    // while they resize it pulls the edge back a step (the window trembles). A window as large as its content follows it.
    if !open {
        builder = builder.with_position(placement.position);
    }
    if !open || size == Size::Content {
        builder = builder.with_inner_size(placement.size);
    }
    let mut builder = builder.with_resizable(size != Size::Content).with_minimize_button(false).with_maximize_button(false);
    // A modal stands above the app's other windows while the app is active, as craft-libs' app-modal windows do
    // (`WindowLevel::standing`): a press on a blocked window leaves it in front, not raised again after. With the app
    // away it is an ordinary window, behind the other app's.
    let active = ctx.input(|input| input.raw.viewports.values().any(|info| info.focused == Some(true)));
    // A tool window stands level with the plugin windows while those are over the main window, so the one used last is in front.
    let above = active && (modal || if appearance { pinned } else { windows_in_front(ctx) });
    builder = builder.with_window_level(if above { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal });
    if let Size::Free(_, min) = size {
        builder = builder.with_min_inner_size(min);
    }
    if let Size::Height(size) = size {
        // A finite height taller than any screen: egui-winit drops a non-finite maximum when it updates the window.
        builder = builder.with_min_inner_size(vec2(size.x, 200.0)).with_max_inner_size(vec2(size.x, 10_000.0));
    }
    let mut closed = false;
    ctx.show_viewport_immediate(viewport, builder, |ui, _class| {
        ui.set_style(ui.ctx().global_style());
        // Each window has its own input: the clipboard keys of its text fields are read here, as the main window's and
        // the separate Mix window's are in theirs.
        crate::shortcuts::clipboard_keys(ui.ctx(), &[]);
        // ⌘W closes the dialog's window, as its close button does.
        // `|=`: a second pass in the frame sees the key no more.
        closed |= ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::W));
        if !modal {
            closed |= escape_closes(ui.ctx(), key);
            crate::shortcuts::leave_keys_to_session(ui.ctx());
        }
        if !open {
            ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
        }
        if size != Size::Content {
            // The user sizes the window; the content fills it.
            egui::CentralPanel::default()
                .frame(egui::Frame::window(ui.style()).corner_radius(0.0).stroke(egui::Stroke::NONE).shadow(egui::Shadow::NONE))
                .show(ui, |ui| body(ui));
            let size = ui.ctx().input(|input| input.viewport().inner_rect).map_or(placement.size, |rect| rect.size());
            ui.ctx().data_mut(|data| data.insert_temp(key, Placement { size, ..placement }));
            closed |= ui.ctx().input(|input| input.viewport().close_requested());
            end_pass(ui.ctx(), key);
            return;
        }
        let style = ui.style().clone();
        // An undecorated egui window at the corner, free to take the size its content wants, which the OS window then
        // takes.
        let shown = egui::Window::new(title)
            .id(key.with("content"))
            .title_bar(false)
            .resizable(false)
            .movable(false)
            .collapsible(false)
            .fixed_pos(Pos2::ZERO)
            .constrain_to(Rect::from_min_size(Pos2::ZERO, vec2(4096.0, 4096.0)))
            .frame(egui::Frame::window(&style).corner_radius(0.0).stroke(egui::Stroke::NONE).shadow(egui::Shadow::NONE))
            .show(ui.ctx(), |ui| body(ui));
        let size = shown.map_or(placement.size, |shown| shown.response.rect.size().round());
        // A window that grows or shrinks keeps its centre, as a sheet keeps its top: from where it is, once open, as the
        // user may have moved it. A new interface zoom resizes it too, though its size in points stays: the sums are in
        // points at zoom 1, which the zoom leaves where they are on screen.
        let zoom = ui.ctx().zoom_factor();
        let mut position = placement.position;
        if size != placement.size || zoom != placement.zoom {
            // The window's place is in points at the zoom of when it was read, which may be the old zoom or the new.
            let read = ui.ctx().input(|input| {
                let zoom = input.viewport().native_pixels_per_point.map_or(placement.zoom, |native| input.pixels_per_point() / native);
                input.viewport().outer_rect.filter(|_| open).map(|rect| rect.min * zoom)
            });
            let at = read.unwrap_or(placement.position * placement.zoom);
            position = (at + (placement.size * placement.zoom - size * zoom) / 2.0) / zoom;
            ui.ctx().send_viewport_cmd(ViewportCommand::OuterPosition(position));
            ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
        ui.ctx().data_mut(|data| data.insert_temp(key, Placement { position, size, zoom }));
        closed |= ui.ctx().input(|input| input.viewport().close_requested());
        end_pass(ui.ctx(), key);
    });
    closed
}

/// A held Escape can repeat or come up in a different window. Mark repeats before the runtime routes Cancel.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(crate) struct Escape {
    held: bool,
}

#[cfg(target_os = "macos")]
impl egui::Plugin for Escape {
    fn debug_name(&self) -> &'static str {
        "soundcraft.escape"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut egui::RawInput) {
        if !native(ctx) {
            self.held = false;
            return;
        }
        if !input.focused && input.viewports.values().all(|v| v.focused == Some(false)) {
            self.held = false;
        }
        for event in &mut input.events {
            if let egui::Event::Key { key: egui::Key::Escape, pressed, repeat, .. } = event {
                *repeat |= *pressed && self.held;
                self.held = *pressed;
            }
        }
    }
}

/// Whether a fresh Escape closes the tool window whose pass this is, as it closes the topmost floating one where they
/// are egui windows (`panels::escape`): not one a menu, a text field or a drag of the window takes. egui ends those
/// before the window draws, so the last pass says whether there was one ([`end_pass`]).
fn escape_closes(ctx: &Context, key: Id) -> bool {
    let taken = ctx.data(|data| data.get_temp::<bool>(key.with("busy"))).unwrap_or(false)
        || crate::framework::any_popup_open(ctx)
        || ctx.dragged_id().is_some();
    !taken && crate::framework::take_escape(ctx)
}

fn typing_key() -> Id {
    Id::unique("soundcraft.os_dialog.typing")
}

/// End of a dialog window's pass: whether a menu, a text field or a drag takes its next Escape, and whether a text
/// field of this window, the one in front, has the keyboard ([`text_focused`]).
fn end_pass(ctx: &Context, key: Id) {
    let typing = ctx.text_edit_focused();
    let busy = typing || crate::framework::any_popup_open(ctx) || ctx.dragged_id().is_some();
    let front = ctx.input(|input| input.focused);
    let pass = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    ctx.data_mut(|data| {
        data.insert_temp(key.with("busy"), busy);
        if typing && front {
            data.insert_temp(typing_key(), pass);
        }
    });
}

/// Whether a text field of a dialog in a window of its own has the keyboard. egui keeps the focus per window, so the
/// main window does not know: the menu bar asks, to leave that field the Edit keys as it does for a field of the main
/// window. True for the pass after too, as [`take_modal`] is.
pub fn text_focused(ctx: &Context) -> bool {
    let pass = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    ctx.data(|data| data.get_temp::<u64>(typing_key())).is_some_and(|noted| noted + 1 >= pass)
}

/// Shows a tool window, modeless, that `open` says is shown: [`show`], closed by its close button or Escape.
pub(crate) fn tool(ctx: &Context, window: egui::Window<'_>, open: &mut bool, title: &str, size: Size, body: impl FnMut(&mut Ui)) {
    if native(ctx) {
        *open &= !show(ctx, window, title, false, size, body);
    } else {
        let shown = window.open(&mut *open).show(ctx, body);
        crate::panels::escape_window(ctx, &shown, open);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_modal_outlasts_frames_that_run_no_pass_but_not_a_pass_that_shows_it_no_more() {
        let ctx = Context::default();
        let viewport = ViewportId::from_hash_of("dialog");
        let pass = |run: &dyn Fn(&mut Ui)| ctx.run_ui(egui::RawInput::default(), |ui| run(ui)).textures_delta.clear();
        pass(&|ui| note_modal(ui.ctx(), viewport));
        assert_eq!(take_modal(&ctx), Some(viewport));
        assert_eq!(take_modal(&ctx), Some(viewport), "a minimised window's logic tick runs no pass");
        pass(&|_| {});
        assert_eq!(take_modal(&ctx), None);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod native_tests;
