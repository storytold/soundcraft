//! Escape closes the topmost floating tool window (Transport, Big Counter, a plugin, Send, Output, About, Session
//! Info), one per press, unless a menu, a text field, a drag, a dialog, Preferences or Search takes it.

use crate::SoundApp;
use egui::{Context, Id, InnerResponse, LayerId};

/// What the floating windows' pass keeps in the context between passes.
#[derive(Clone, Default)]
struct State {
    /// A menu, a text field or a drag was under way at the end of the last pass. egui ends them on Escape before the
    /// windows draw, so this pass can no longer see that the Escape was theirs.
    busy: bool,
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
    let taken = last.busy || ctx.dragged_id().is_some() || crate::framework::overlay_open(app, ctx);
    let target = if !taken && crate::framework::escape_pressed(ctx) { topmost(ctx, &last.layers) } else { None };
    ctx.data_mut(|d| d.insert_temp(state_id(), State { busy: false, layers: Vec::new(), target }));
}

/// After a floating window's `show`: closes it when it is this Escape's target, else notes it for the next pass.
pub(crate) fn window<R>(ctx: &Context, shown: &Option<InnerResponse<R>>, open: &mut bool) {
    let Some(shown) = shown else { return };
    let layer = shown.response.layer_id;
    ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        if state.target == Some(layer) {
            *open = false;
        } else if *open {
            state.layers.push(layer);
        }
    });
}

/// End of the pass: whether a menu, a text field or a drag takes the next Escape.
pub(crate) fn end(ctx: &Context) {
    let busy = egui::Popup::is_any_open(ctx) || ctx.text_edit_focused() || ctx.dragged_id().is_some();
    ctx.data_mut(|d| d.get_temp_mut_or_default::<State>(state_id()).busy = busy);
}

/// The last of `layers` in egui's back-to-front layer order: the window drawn on top.
fn topmost(ctx: &Context, layers: &[LayerId]) -> Option<LayerId> {
    ctx.memory(|m| m.layer_ids().filter(|layer| layers.contains(layer)).last())
}
