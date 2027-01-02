//! Plugin windows in native windows of their own (Window › Plugins in Separate Windows), so they can stand outside the
//! main window, also on another monitor. They show what they show inside it ([`super::plugins::contents`]).

use egui::{Context, Id, Pos2, Vec2, ViewportId, pos2, vec2};

use super::SoundApp;
use super::plugins::{Contents, Popups, contents};
use crate::plugin_windows::Slot;

/// How far a new window stands from the main window's corner, and from the one opened before it.
const FIRST: Vec2 = vec2(80.0, 90.0);
const STEP: f32 = 26.0;
/// The main window's passes from the click that asks for a system file dialog to the one that opens it.
const DIALOG_WAIT: u64 = 2;

/// The native plugin windows, for as long as the app runs.
#[derive(Default)]
pub(crate) struct NativeWindows {
    open: Vec<Native>,
    /// Where each slot's window stood when it was last seen, for when it opens again.
    places: Vec<(Slot, Pos2)>,
    made: u64,
    /// Where the reusable window last stood, whichever slot it showed.
    reusable_at: Option<Pos2>,
    /// The connected monitors, in the pass after a window that has just opened asked for them.
    monitors: Option<Vec<egui::Rect>>,
    /// The button whose system file dialog waits for these windows to come down, and the main window's pass that
    /// clicked it.
    file_dialog: Option<(Id, u64)>,
}

struct Native {
    at: Slot,
    /// Stays with the window when it shows another slot's plugin.
    id: ViewportId,
    /// Where it was asked to open. Asked for again it would move back there, so it stays as it was.
    start: Option<Pos2>,
    focused: bool,
    /// A text field in it had the keyboard when it last drew.
    text: bool,
    /// A menu, a text field or a drag was open when it last drew, which takes the next Escape, or Escape was still
    /// down, whose repeats are no presses of their own.
    busy: bool,
    /// Whether a dialog was open in the main window when it last drew.
    dialog: bool,
    /// It was seen on a connected monitor, or brought back to one, since it opened.
    on_screen: bool,
}

impl NativeWindows {
    /// Whether `id` is one of these windows.
    pub fn has(&self, id: ViewportId) -> bool {
        self.open.iter().any(|w| w.id == id)
    }

    /// Whether one of them has just opened, and may stand where a monitor was that is gone.
    pub fn wants_monitors(&self) -> bool {
        self.open.iter().any(|w| !w.on_screen)
    }

    /// Whether a button is held in one of them, as of its last pass.
    pub fn pointer_down(&self, ctx: &Context) -> bool {
        self.open.iter().any(|w| ctx.input_for(w.id, |i| i.pointer.any_down()))
    }

    /// The slot whose window has the keyboard.
    pub fn focused(&self) -> Option<Slot> {
        self.open.iter().find(|w| w.focused).map(|w| w.at)
    }

    /// Whether a text field in one of them has the keyboard.
    pub fn text_focused(&self) -> bool {
        self.open.iter().any(|w| w.focused && w.text)
    }

    /// Forgets the windows of slots that aren't `open` any more, but for the one about to show `next` instead.
    fn keep(&mut self, open: &[Slot], next: Option<(Slot, Slot)>) {
        self.open.retain(|w| open.contains(&w.at) || next.is_some_and(|(new, old)| old == w.at && open.contains(&new)));
    }

    /// The window of `at`: its own, the one that showed `replaced`, or a new one where `at` had one before, else at `from`.
    /// Either place steps off from every open window that stands there.
    fn window(&mut self, at: Slot, replaced: Option<Slot>, from: Option<Pos2>) -> usize {
        // The window that showed `replaced` goes first: a kept window of `at` closed in the same pass has left its
        // record behind, which must not take the reusable window's place.
        let swapped = replaced.filter(|old| *old != at).and_then(|old| self.open.iter().find(|w| w.at == old).map(|w| w.id));
        if let Some(id) = swapped {
            self.open.retain(|w| w.at != at);
            if let Some(i) = self.open.iter().position(|w| w.id == id) {
                if let Some(w) = self.open.get_mut(i) {
                    w.at = at;
                }
                return i;
            }
        }
        if let Some(i) = self.open.iter().position(|w| w.at == at) {
            return i;
        }
        let seen = self.places.iter().find(|(slot, _)| *slot == at).map(|(_, place)| *place);
        let start = seen.or(from).map(|place| self.free_place(place));
        self.made += 1;
        let id = ViewportId::from_hash_of(("soundcraft.plugin", self.made));
        self.open.push(Native { at, id, start, focused: false, text: false, busy: false, dialog: false, on_screen: false });
        self.open.len() - 1
    }

    /// `from`, or as many steps on from there as it takes to stand off from every open window.
    fn free_place(&self, from: Pos2) -> Pos2 {
        let place = |w: &Native| self.places.iter().find(|(slot, _)| *slot == w.at).map(|(_, place)| *place).or(w.start);
        let taken = |at: Pos2| self.open.iter().filter_map(place).any(|p| p.distance(at) < STEP);
        // Each window is in the way of at most two steps.
        (0..=2 * self.open.len()).map(|n| from + Vec2::splat(STEP * n as f32)).find(|at| !taken(*at)).unwrap_or(from)
    }

    fn stands(&mut self, at: Slot, place: Pos2) {
        match self.places.iter_mut().find(|(slot, _)| *slot == at) {
            Some(seen) => seen.1 = place,
            None => self.places.push((at, place)),
        }
    }
}

/// Whether plugin windows are native ones now: asked for, and possible here.
pub(super) fn on(app: &SoundApp, ctx: &Context) -> bool {
    app.ui.plugins_separate && !ctx.embed_viewports()
}

/// Whether the system file dialog of the button `key` is to open in this pass. Ask in every pass that draws the button,
/// with `clicked` on its click.
///
/// The dialog blocks the pass that opens it, and a native window takes a new level only once it has drawn. With native
/// plugin windows open, the dialog therefore waits until they have all drawn at the normal level, so that none of them
/// covers it. A button that is gone by then, or is about another slot, opens none.
pub(crate) fn file_dialog_due(app: &mut SoundApp, ctx: &Context, key: Id, clicked: bool) -> bool {
    let key = key.with(ctx.viewport_id());
    let now = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    let windows = &mut app.native_plugins;
    if let Some((waiting, asked)) = windows.file_dialog
        && waiting == key
        && now <= asked + DIALOG_WAIT
    {
        if now < asked + DIALOG_WAIT {
            return false;
        }
        windows.file_dialog = None;
    } else if !clicked {
        return false;
    } else if !windows.open.is_empty() {
        windows.file_dialog = Some((key, now));
        ctx.request_repaint_of(ViewportId::ROOT);
        return false;
    }
    // The windows that were lowered go up again in the pass after the dialog.
    ctx.request_repaint_of(ViewportId::ROOT);
    true
}

/// Before the plugin windows draw.
pub(super) fn begin(app: &mut SoundApp, ctx: &Context) {
    let now = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
    app.native_plugins.file_dialog.take_if(|(_, asked)| now > *asked + DIALOG_WAIT);
    if app.native_plugins.file_dialog.is_some() {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
    if on(app, ctx) {
        // A hosted plugin's own editor has a window with SoundCraft's rows on top, which is none of these.
        let open: Vec<Slot> = app.ui.plugin_windows.iter().copied().filter(|&at| !super::plugin_dock::shows(app, at)).collect();
        app.native_plugins.keep(&open, app.ui.plugin_window_focus.replaced);
    } else if !app.native_plugins.open.is_empty() {
        // On Windows a plugin's own editor belongs to the window it was opened from, and is destroyed with it: it is
        // closed first, while the plugin still has it. One in a window with SoundCraft's rows on top belongs to that
        // window, which stays.
        if cfg!(windows) {
            let open = app.player().map(|p| p.open_editors()).unwrap_or_default();
            for (track, slot) in open.into_iter().filter(|&at| !super::plugin_dock::shows(app, at)) {
                if let Some(p) = app.player() {
                    p.close_editor(track, slot);
                }
            }
        }
        app.native_plugins.open.clear();
    }
    app.native_plugins.monitors = if app.native_plugins.wants_monitors() { app.video_window.monitors.take() } else { None };
}

/// Whether something is to be answered in the main window: a dialog, Search, a modal (`held`) or the notice of a crash.
fn covered(app: &SoundApp, held: bool) -> bool {
    held || crate::mix_window::dialog_in_main(app) || !app.plugin_crash_notices.is_empty()
}

/// Shows `view` in a native window, opened with room for `size`. Returns whether it stays open.
pub(super) fn show(app: &mut SoundApp, ctx: &Context, view: &Contents<'_>, title: &str, size: Vec2, popups: &mut Popups) -> bool {
    let at = view.at;
    let replaced = app.ui.plugin_window_focus.replaced.take_if(|(new, _)| *new == at).map(|(_, old)| old);
    let main = ctx.input(|i| i.viewport().outer_rect).map(|r| r.min);
    // The reusable window is one window to the user: for a slot that had none yet it opens where it last stood.
    let reusable = view.role == crate::plugin_windows::Role::Reusable;
    let last = app.native_plugins.reusable_at.filter(|_| reusable);
    let index = app.native_plugins.window(at, replaced, last.or(main.map(|m| m + FIRST)));
    let Some((id, start, was_busy, dialog_before)) = app.native_plugins.open.get(index).map(|w| (w.id, w.start, w.busy, w.dialog)) else {
        return true;
    };
    // A modal dialog in the main window holds back the shortcuts and the controls here too, as in the separate Mix window.
    let held = app.ui.show_search || crate::framework::modal_open(ctx);
    // Over the main window while SoundCraft is in use, and out of the way of other programs, of what is to be
    // answered in the main window, and of a system file dialog about to open.
    let in_use = ctx.input(|i| i.raw.viewports.values().any(|v| v.focused == Some(true)));
    let level = if in_use && !covered(app, held) && app.native_plugins.file_dialog.is_none() {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::Normal
    };
    crate::os_dialog::note_windows_in_front(ctx);
    let mut builder =
        crate::os_window::builder().with_title(title).with_inner_size(size).with_min_inner_size([240.0, 120.0]).with_window_level(level);
    if let Some(start) = start {
        builder = builder.with_position(start);
    }
    let stays = ctx.show_viewport_immediate(id, builder, |ui, _| {
        ui.set_style(ui.ctx().global_style());
        let ctx = ui.ctx().clone();
        // What is to be answered in the main window keeps the keyboard until then.
        if view.focus_into && !covered(app, held) {
            // The OS gives a minimised window no focus: it comes back first.
            if ctx.input(|i| i.viewport().visible()) == Some(false) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        // With the keyboard, as of the last pass: the macOS menu bar runs its items before the windows draw.
        let keyboard = ctx.input(|i| i.viewport().focused) == Some(true);
        let dialog = if keyboard { dialog_before } else { crate::mix_window::dialog_in_main(app) };
        // Before the shortcuts take them.
        let keys = crate::mix_window::keys_pressed(&ctx);
        crate::shortcuts::clipboard_keys(&ctx, &[]);
        // The main window's pass saw only its own pointer: a knob held here is held too.
        app.pointer_down |= ctx.input(|i| i.pointer.any_down());
        // And the keys of a control focused here go on with its undo step, as they do in the main window.
        let drag_ended = app.end_step_at_new_gesture(&ctx);
        app.wants_keyboard |= keyboard && !drag_ended && crate::framework::widget_has_keyboard(&ctx);
        if ctx.input(|i| i.pointer.any_pressed()) {
            app.end_plugin_turn();
        }
        if !held {
            // The main window's dialogs go by its own focus, which this window's shortcuts must leave as it was.
            let main_focus = (app.dialogs.focus_elsewhere, app.dialogs.focus_before);
            crate::shortcuts::handle(app, &ctx);
            (app.dialogs.focus_elsewhere, app.dialogs.focus_before) = main_focus;
        }
        // What is up in the main window takes Escape first, as it does from a plugin window in there: the main window
        // gets this one with its next input, since it sees only its own keys.
        let covered = covered(app, held);
        let escape = !was_busy && crate::framework::escape_pressed(&ctx);
        if escape && covered {
            app.escape_for_main = true;
        }
        let escape = escape && !covered;
        let fill = view.backdrop().unwrap_or(ui.visuals().window_fill);
        let closed = egui::Frame::NONE.fill(fill).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            // The OS window has corners of its own.
            ui.visuals_mut().window_corner_radius = egui::CornerRadius::ZERO;
            // The modal's layer is the main window's: it does not reach the controls here, which would still edit the session.
            ui.add_enabled_ui(!held, |ui| contents(app, ui, view, popups)).inner
        });
        let closed = closed.inner;
        // A dialog asked for here opens in the main window, and has the keyboard until it is answered.
        let dialog_now = crate::mix_window::dialog_in_main(app);
        if !dialog && dialog_now {
            crate::mix_window::bring_forward_after(app, crate::MainWindow::Edit, keys, true);
        }
        if !app.ui.mix_separate {
            crate::mix_window::come_forward(app, &ctx);
        }
        let (focused, close, outer) = ctx.input(|i| (i.focused, i.viewport().close_requested(), i.viewport().outer_rect));
        let text = ctx.text_edit_focused();
        if let Some(w) = app.native_plugins.open.get_mut(index) {
            (w.focused, w.text, w.dialog) = (focused, text, dialog_now);
            w.busy = text || crate::framework::any_popup_open(&ctx) || ctx.dragged_id().is_some() || ctx.input(|i| i.key_down(egui::Key::Escape));
        }
        let NativeWindows { open, monitors, .. } = &mut app.native_plugins;
        let moved = match open.get_mut(index).filter(|w| !w.on_screen).zip(monitors.as_ref()) {
            Some((w, monitors)) => {
                w.on_screen = true;
                super::video_window::bring_to(&ctx, outer, monitors)
            }
            None => false,
        };
        // (a minimised window is nowhere: some systems give a place far off the screen)
        let seen = ctx.input(|i| i.viewport().visible()) != Some(false);
        if let Some(outer) = outer.filter(|_| seen && !moved) {
            let place = pos2(outer.min.x, outer.min.y);
            app.native_plugins.stands(at, place);
            if reusable {
                app.native_plugins.reusable_at = Some(place);
            }
        }
        !(close || closed || escape)
    });
    if view.focus_into {
        app.ui.plugin_window_focus.into = None;
    }
    stays
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::TrackId;

    /// A new window stands off from the open ones, also when one opened earlier has closed.
    #[test]
    fn a_new_window_covers_no_open_one() {
        let mut windows = NativeWindows::default();
        let slot = |i| (TrackId(1), i);
        let main = Some(pos2(100.0, 100.0));
        for i in 0..3 {
            windows.window(slot(i), None, main);
        }
        windows.keep(&[slot(1), slot(2)], None);
        for i in 3..6 {
            windows.window(slot(i), None, main);
        }
        let starts: Vec<Pos2> = windows.open.iter().filter_map(|w| w.start).collect();
        assert_eq!(starts.len(), 5);
        for (i, a) in starts.iter().enumerate() {
            assert!(starts.iter().skip(i + 1).all(|b| a.distance(*b) > 1.0), "{starts:?}");
        }
    }

    /// A kept window for a slot the reusable window showed before steps off from the reusable window.
    #[test]
    fn a_remembered_place_steps_off_from_an_open_window() {
        let mut windows = NativeWindows::default();
        let (a, b) = ((TrackId(1), 0), (TrackId(1), 1));
        let main = Some(pos2(100.0, 100.0));
        windows.window(a, None, main);
        let place = pos2(300.0, 200.0);
        windows.stands(a, place);
        windows.window(b, Some(a), main);
        windows.stands(b, place);
        let kept = windows.window(a, None, main);
        let start = windows.open[kept].start.expect("a start");
        assert!(start.distance(place) >= STEP, "{start:?}");
    }

    /// The reusable window keeps its own window when it swaps to a slot whose kept window closed in the same pass.
    #[test]
    fn a_swap_to_a_slot_whose_kept_window_just_closed_keeps_the_reusable_window() {
        let mut windows = NativeWindows::default();
        let (reusable, kept) = ((TrackId(1), 0), (TrackId(1), 1));
        let main = Some(pos2(100.0, 100.0));
        let first = windows.window(reusable, None, main);
        windows.window(kept, None, main);
        let id = windows.open[first].id;
        windows.keep(&[kept], Some((kept, reusable)));
        let shown = windows.window(kept, Some(reusable), main);
        assert_eq!(windows.open.len(), 1);
        assert_eq!((windows.open[shown].id, windows.open[shown].at), (id, kept));
    }

    /// The window about to show another slot stays only as long as that slot has a window to show.
    #[test]
    fn a_swap_to_a_slot_that_is_gone_keeps_no_window() {
        let mut windows = NativeWindows::default();
        let (old, new) = ((TrackId(1), 0), (TrackId(1), 1));
        windows.window(old, None, None);
        windows.keep(&[new], Some((new, old)));
        assert_eq!(windows.open.len(), 1);
        windows.keep(&[], Some((new, old)));
        assert!(windows.open.is_empty());
    }
}
