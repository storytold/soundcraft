//! Escape closes the topmost floating tool window, one per press, unless a menu, a text field, a drag, a dialog,
//! Preferences, Search or the notice of a crash takes it. Every such window calls [`window`] after its `show`: one
//! that doesn't would let Escape close a window behind it. [`enter`] learns from the same calls which window just
//! opened.

use super::enter;
use crate::SoundApp;
use egui::{Context, Id, InnerResponse, LayerId};

/// What the floating windows' pass keeps in the context between passes.
#[derive(Clone, Default)]
struct State {
    /// A menu (the Input Quantize menu too) or a text field held the keyboard at the end of the last pass. They close
    /// on Escape before the windows draw, so this pass can no longer see that the Escape was theirs.
    busy: bool,
    /// The same for a drag, which egui ends on Escape.
    dragging: bool,
    /// Escape was still down at the end of the last pass, so what comes now is the key's repeat, not a press of its own.
    held: bool,
    /// The layers of the floating windows drawn in this pass, for the next pass's Escape.
    layers: Vec<LayerId>,
    /// The window this pass's Escape closes.
    target: Option<LayerId>,
}

fn state_id() -> Id {
    Id::unique("floating_window_escape")
}

/// Start of the floating windows' pass: on an untaken Escape, picks the topmost of the windows drawn last pass.
pub(crate) fn begin(app: &SoundApp, ctx: &Context) {
    let last: State = ctx.data(|d| d.get_temp(state_id())).unwrap_or_default();
    // On a slow frame the key can come up and go down again in one pass: that press is its own.
    let pressed_anew = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, repeat: false, .. });
    let repeat = last.held && !ctx.input(|i| i.raw.events.iter().any(pressed_anew));
    // The notice of a crash closes on Escape too, and is drawn after these windows.
    let on_top = !app.plugin_crash_notices.is_empty() || crate::framework::overlay_open(app, ctx);
    let taken = last.busy || last.dragging || repeat || ctx.dragged_id().is_some() || on_top;
    let target = if !taken && crate::framework::escape_pressed(ctx) { topmost(ctx, &last.layers) } else { None };
    enter::begin(ctx);
    ctx.data_mut(|d| d.insert_temp(state_id(), State { target, ..State::default() }));
}

/// After a floating window's `show`: closes it when it is this Escape's target, else notes it for the next pass.
pub(crate) fn window<R>(ctx: &Context, shown: &Option<InnerResponse<R>>, open: &mut bool) {
    let Some(shown) = shown else { return };
    let layer = shown.response.layer_id;
    crate::widgets::show_title_button_focus(ctx, &shown.response);
    ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        if state.target == Some(layer) {
            *open = false;
        } else if *open {
            state.layers.push(layer);
        }
    });
}

/// End of the pass: whether a menu, a text field or a drag takes the next Escape, and whether Escape is still down.
pub(crate) fn end(ctx: &Context) {
    let busy = egui::Popup::is_any_open(ctx) || ctx.text_edit_focused() || crate::input_quantize::menu_open(ctx);
    let dragging = ctx.dragged_id().is_some();
    let held = ctx.input(|i| i.key_down(egui::Key::Escape));
    ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        (state.busy, state.dragging, state.held) = (busy, dragging, held);
    });
    enter::end(ctx, ctx.data(|d| d.get_temp::<State>(state_id())).unwrap_or_default().layers);
}

/// A drag was cancelled between two passes, so the next Escape is not its own.
pub(crate) fn drag_cancelled(ctx: &Context) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<State>(state_id()).dragging = false);
}

/// The last of `layers` in egui's back-to-front layer order: the window drawn on top.
fn topmost(ctx: &Context, layers: &[LayerId]) -> Option<LayerId> {
    ctx.memory(|m| m.layer_ids().filter(|layer| layers.contains(layer)).last())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drag Escape itself ends takes that Escape. One cancelled before the pass (a scripted gesture that expired)
    /// leaves it to the windows.
    #[test]
    fn only_a_drag_still_under_way_takes_the_escape() {
        for (cancelled, closes) in [(false, false), (true, true)] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let ctx = Context::default();
            let mut open = true;
            let mut pass = |app: &mut SoundApp, drag: bool, escape: bool| {
                let mut raw = egui::RawInput::default();
                app.raw_input_hook(&ctx, &mut raw);
                if escape {
                    let (key, modifiers) = (egui::Key::Escape, egui::Modifiers::NONE);
                    raw.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
                }
                let mut out = ctx.run_ui(raw, |ui| {
                    let ctx = ui.ctx();
                    begin(app, ctx);
                    let mut shown_open = open;
                    let shown = egui::Window::new("Tool").open(&mut shown_open).show(ctx, |ui| ui.label("Tool"));
                    window(ctx, &shown, &mut open);
                    if drag {
                        ctx.set_dragged_id(Id::unique("title bar"));
                    }
                    end(ctx);
                });
                out.textures_delta.clear();
            };
            pass(&mut app, false, false);
            pass(&mut app, true, false);
            app.cancel_synthetic_pointer = cancelled;
            pass(&mut app, false, true);
            assert_eq!(!open, closes, "cancelled before the pass: {cancelled}");
        }
    }
}
