//! The way into a floating tool window by keyboard. The window opens without taking the focus, so Play and the other
//! single keys go on working. When a key opened it, a Tab pressed next goes to its first control, not to the next clip
//! or through the whole Edit window. When it closes, the focus goes back to where it was.

use egui::{Context, Id, LayerId};

/// How many passes after a key press a new window still counts as opened by it: a menu runs its command a pass later.
const OPENING_PASSES: u64 = 4;

#[derive(Clone, Default)]
struct State {
    /// The pass of the last key press, unless the pointer was pressed since.
    key_pass: Option<u64>,
    /// The floating windows drawn in the last pass.
    before: Vec<LayerId>,
    /// A dialog drawn in this pass that leaves the session usable (Strip Silence).
    dialog: Option<LayerId>,
    /// The window a key just opened, and its first control once it has one: the next Tab goes there.
    offered: Option<(LayerId, Option<Id>)>,
    /// Whether nothing had the focus at the end of the last pass.
    nothing_focused: bool,
    /// The window Tab went into, and what had the focus before.
    entered: Option<(LayerId, Option<Id>)>,
}

fn state_id() -> Id {
    Id::unique("floating_window_enter")
}

/// Start of the floating windows' pass.
pub(super) fn begin(ctx: &Context) {
    let pass = ctx.cumulative_pass_nr();
    let (key, pointer) = ctx.input(|i| {
        let key = i.raw.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, repeat: false, .. }));
        (key, i.pointer.any_pressed())
    });
    ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        if key || pointer {
            state.offered = None;
            state.key_pass = (!pointer).then_some(pass);
        }
    });
}

/// Notes a dialog drawn in this pass that floats beside the session, so Tab goes into it as into a tool window.
pub(crate) fn floating_dialog(ctx: &Context, layer: LayerId) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<State>(state_id()).dialog = Some(layer));
}

/// End of the pass, in which the tool windows `drawn` were shown.
pub(super) fn end(ctx: &Context, mut drawn: Vec<LayerId>) {
    let pass = ctx.cumulative_pass_nr();
    let mut state: State = ctx.data(|d| d.get_temp(state_id())).unwrap_or_default();
    drawn.extend(state.dialog.take());
    if state.key_pass.is_some_and(|key| pass - key <= OPENING_PASSES)
        && let Some(&new) = drawn.iter().rfind(|layer| !state.before.contains(layer))
    {
        state.offered = Some((new, None));
    }
    let focused = ctx.memory(|m| m.focused());
    let layer = |id| ctx.read_response(id).map(|r| r.layer_id);
    if let Some((window, first)) = &mut state.offered {
        *first = first_control(ctx, *window);
    }
    // With nothing focused the runtime takes the Tab itself, for the first control of the Edit window. The session view
    // takes the focus back without a Tab, as after Search closed.
    let from_nothing = state.nothing_focused && crate::framework::widget_has_keyboard(ctx);
    let taken = focused.filter(|id| from_nothing && state.offered.is_some_and(|(window, _)| layer(*id) != Some(window)));
    if let (Some(_), Some((window, Some(first)))) = (taken, state.offered) {
        state.offered = None;
        state.entered = Some((window, None));
        ctx.memory_mut(|m| m.request_focus(first));
    }
    state.nothing_focused = focused.is_none();
    // A window that took the focus itself, and one that closed again, need no Tab.
    state.offered = state.offered.filter(|(window, _)| drawn.contains(window) && focused.and_then(layer) != Some(*window));
    if let Some((window, from)) = state.entered
        && !drawn.contains(&window)
    {
        state.entered = None;
        if focused.is_none_or(|id| layer(id).is_none_or(|at| at == window)) {
            if let Some(from) = from {
                ctx.memory_mut(|m| m.request_focus(from));
            }
            ctx.request_repaint();
        }
    }
    state.before = drawn;
    ctx.data_mut(|d| d.insert_temp(state_id(), state));
}

/// The first control in the window on `layer` below its title strip, or the first of the strip's buttons in a window
/// that has no other.
fn first_control(ctx: &Context, layer: LayerId) -> Option<Id> {
    let title = layer.id.with("__title_click");
    let strip = ctx.read_response(title).map(|r| r.rect.y_range());
    let controls: Vec<Id> = ctx.memory(|m| m.focus_candidates().iter().filter(|c| c.layer == layer && c.id != title).map(|c| c.id).collect());
    let below = |id: &&Id| ctx.read_response(**id).is_some_and(|r| strip.is_none_or(|strip| !strip.contains(r.rect.center().y)));
    controls.iter().find(below).or(controls.first()).copied()
}

/// Whether the next Tab goes into a window that just opened.
pub(crate) fn offered(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<State>(state_id())).is_some_and(|state| state.offered.is_some_and(|(_, first)| first.is_some()))
}

/// Tab: goes to the first control of the window a key just opened. False when there is none.
pub(crate) fn enter(ctx: &Context) -> bool {
    let from = ctx.memory(|m| m.focused());
    let first = ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        let (window, first) = state.offered.take()?;
        state.entered = Some((window, from));
        first
    });
    let Some(first) = first else { return false };
    ctx.memory_mut(|m| m.request_focus(first));
    true
}
