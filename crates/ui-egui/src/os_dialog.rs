//! Dialogs in OS windows of their own on macOS, as the platform's dialogs are: a modal one blocks the app's other
//! windows (`FrameInput::app_modal`), and its window takes the size of its content. Elsewhere, and where viewports are
//! embedded (the web, tests), a dialog is the egui window it always was.

use egui::{Context, Id, Pos2, Rect, Ui, Vec2, ViewportCommand, ViewportId, vec2};

/// Whether dialogs open in OS windows of their own.
pub(crate) fn native(ctx: &Context) -> bool {
    cfg!(target_os = "macos") && !ctx.embed_viewports()
}

/// The window of the modal dialog shown in the last pass, for the next frame's `FrameInput::app_modal`.
fn modal_key() -> Id {
    Id::unique("soundcraft.os_dialog.modal")
}

/// The window of the modal dialog shown since the last call: the app's other windows wait for it.
pub(crate) fn take_modal(ctx: &Context) -> Option<ViewportId> {
    ctx.data_mut(|data| data.remove_temp::<ViewportId>(modal_key()))
}

/// Where a dialog's window is and how large, kept while it is open.
#[derive(Clone, Copy)]
struct Placement {
    position: Pos2,
    size: Vec2,
}

/// How large a dialog's OS window is.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Size {
    /// As large as its content; not resizable.
    Content,
    /// Opens at this size; the user resizes it either way.
    Free(Vec2),
    /// Opens at this size; the user resizes only its height.
    Height(Vec2),
}

/// Shows a dialog: `window` where dialogs are egui windows, otherwise an OS window titled `title`, in front of the main
/// window, sized as `size` says. Returns whether the OS
/// window was asked to close (its close button), which the dialog takes as Cancel or Close. `body` reads its keys from
/// the window it is in; egui may draw it more than once a frame.
pub(crate) fn show(ctx: &Context, window: egui::Window<'_>, title: &str, modal: bool, size: Size, mut body: impl FnMut(&mut Ui)) -> bool {
    if !native(ctx) {
        window.show(ctx, body);
        return false;
    }
    let viewport = ViewportId::from_hash_of(("soundcraft.dialog", title));
    if modal {
        ctx.data_mut(|data| data.insert_temp(modal_key(), viewport));
    }
    let key = Id::unique(viewport);
    // A window that is not open yet is placed anew, over the middle of the main window, as its egui window was.
    let open = ctx.input(|input| input.raw.viewports.contains_key(&viewport));
    let placement = ctx.data(|data| data.get_temp::<Placement>(key)).filter(|_| open).unwrap_or_else(|| {
        let size = match size {
            Size::Content => vec2(420.0, 180.0),
            Size::Free(size) | Size::Height(size) => size,
        };
        let main = ctx.input_for(ViewportId::ROOT, |input| input.viewport().outer_rect).unwrap_or(Rect::ZERO);
        Placement { position: main.center() - size / 2.0 - vec2(0.0, 80.0), size }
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
    if modal {
        builder = builder.with_window_level(if active { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal });
    }
    if let Size::Height(size) = size {
        // A finite height taller than any screen: egui-winit drops a non-finite maximum when it updates the window.
        builder = builder.with_min_inner_size(vec2(size.x, 200.0)).with_max_inner_size(vec2(size.x, 10_000.0));
    }
    let mut closed = false;
    ctx.show_viewport_immediate(viewport, builder, |ui, _class| {
        ui.set_style(ui.ctx().global_style());
        // ⌘W closes the dialog's window, as its close button does.
        closed = ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::W));
        if !open {
            ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
        }
        if size != Size::Content {
            // The user sizes the window; the content fills it.
            egui::CentralPanel::default()
                .frame(egui::Frame::window(ui.style()).corner_radius(0.0).stroke(egui::Stroke::NONE).shadow(egui::Shadow::NONE))
                .show(ui, |ui| body(ui));
            let size = ui.ctx().input(|input| input.viewport().inner_rect).map_or(placement.size, |rect| rect.size());
            ui.ctx().data_mut(|data| data.insert_temp(key, Placement { position: placement.position, size }));
            closed |= ui.ctx().input(|input| input.viewport().close_requested());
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
        // A window that grows or shrinks keeps its centre, as a sheet keeps its top.
        let position = if open { placement.position } else { placement.position - (size - placement.size) / 2.0 };
        ui.ctx().data_mut(|data| data.insert_temp(key, Placement { position, size }));
        closed |= ui.ctx().input(|input| input.viewport().close_requested());
    });
    closed
}
