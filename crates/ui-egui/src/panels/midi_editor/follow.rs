//! Follow the transport in the piano roll, in clip-relative ticks.
use super::MidiView;
use crate::edit_window::scroll::{FollowFrame, ScrollFollowMode, follow_mode_update};

#[derive(Debug, Clone, Default)]
pub(super) struct State {
    last_view: Option<(f64, f32, f32)>,
    hold: bool,
    behind: bool,
}

/// Capture the view before this frame's wheel and zoom input.
pub(super) fn begin_frame(state: &mut State, view: &MidiView) {
    if state.last_view.is_none() {
        state.last_view = Some((view.left_tick, view.x_zoom, view.row_h));
    }
}

/// The Edit window's follow policy works in integer positions. Here those positions are
/// clip-relative ticks, so the same policy also follows correctly across tempo changes.
pub(super) fn update(state: &mut State, view: &mut MidiView, mode: &str, playing: bool, play_tick: Option<f64>, interacting: bool) {
    if !playing || ScrollFollowMode::parse(mode) == ScrollFollowMode::None {
        *state = State::default();
        return;
    }
    let mode = ScrollFollowMode::parse(mode);
    let current = (view.left_tick, view.x_zoom, view.row_h);
    let zoomed = state.last_view.is_some_and(|(_, x, row)| x != current.1 || row != current.2);
    let panned = state.last_view.is_some_and(|(left, _, _)| left != current.0) && !zoomed;
    state.hold |= panned;
    let width = view.visible_ticks();
    if let Some(tick) = play_tick.filter(|t| t.is_finite() && width > 0.0) {
        let visible = tick >= view.left_tick && tick <= view.left_tick + width;
        let behind = tick - width / 2.0 < view.left_tick;
        // Continuous follow resumes once the playhead catches the centre after a pan.
        // Page follow resumes as soon as the playhead is visible again.
        // Zoom owns this frame. If it moved the playhead out of view, wait for
        // it to return; otherwise a zoom is not a lasting manual pan.
        state.hold |= zoomed && !visible;
        if !panned && !zoomed && visible && (mode == ScrollFollowMode::Page || (state.behind && !behind)) {
            state.hold = false;
        }
        state.behind = behind;
        if !interacting && !zoomed {
            let left = view.left_tick.round() as i64;
            let (hold, target) = follow_mode_update(
                mode,
                FollowFrame {
                    playing: true,
                    mode_follow: true,
                    playhead_visible: visible,
                    cur: left,
                    last_scroll: left,
                    last_follow_to: None,
                    hold: state.hold,
                    pos: tick.round() as i64,
                },
                1.0,
                width,
            );
            state.hold = hold;
            if let Some(to) = target {
                view.left_tick = to as f64;
                view.clamp();
            }
        }
    }
    state.last_view = Some((view.left_tick, view.x_zoom, view.row_h));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> MidiView {
        MidiView { x_zoom: 4.0, left_tick: 0.0, span_ticks: 1000.0, len_ticks: 1000, roll: egui::vec2(400.0, 200.0), ..Default::default() }
    }

    #[test]
    fn first_playback_frame_keeps_the_zoom_anchor() {
        let (mut state, mut view) = (State::default(), view());
        view.span_ticks = 100_000.0;
        view.len_ticks = 100_000;
        begin_frame(&mut state, &view);
        view.zoom_x(2.0, 400.0);
        let anchored = view.left_tick;
        assert!(10_000.0 < anchored);
        update(&mut state, &mut view, "page", true, Some(10_000.0), false);
        assert_eq!(view.left_tick, anchored);
        update(&mut state, &mut view, "page", true, Some(15_000.0), false);
        update(&mut state, &mut view, "page", true, Some(26_000.0), false);
        assert!(view.left_tick > anchored, "follow resumes after the playhead returns");
    }

    #[test]
    fn page_follows_only_when_the_playhead_leaves_the_view() {
        let (mut state, mut view) = (State::default(), view());
        update(&mut state, &mut view, "page", true, Some(100.0), false);
        assert_eq!(view.left_tick, 0.0);
        update(&mut state, &mut view, "page", true, Some(300.0), false);
        assert!(view.left_tick > 0.0);
        update(&mut state, &mut view, "page", true, Some(20.0), false);
        assert!(view.left_tick <= 20.0, "a loop wrap returns to the playhead");
    }

    #[test]
    fn disabled_stopped_and_outside_playback_leave_the_view_alone() {
        let (mut state, mut view) = (State::default(), view());
        for (mode, playing, tick) in [("none", true, Some(800.0)), ("page", false, Some(800.0)), ("continuous", true, None)] {
            update(&mut state, &mut view, mode, playing, tick, false);
            assert_eq!(view.left_tick, 0.0);
        }
    }

    #[test]
    fn manual_pan_and_zoom_pause_follow_until_the_playhead_returns() {
        let (mut state, mut view) = (State::default(), view());
        update(&mut state, &mut view, "page", true, Some(100.0), false);
        view.left_tick = 500.0;
        update(&mut state, &mut view, "page", true, Some(110.0), true);
        view.x_zoom = 5.0;
        update(&mut state, &mut view, "page", true, Some(120.0), false);
        assert_eq!(view.left_tick, 500.0);
        update(&mut state, &mut view, "page", true, Some(550.0), false);
        update(&mut state, &mut view, "page", true, Some(800.0), false);
        assert!(view.left_tick > 500.0);
    }

    #[test]
    fn continuous_follow_centres_and_respects_gestures_and_clip_end() {
        let (mut state, mut view) = (State::default(), view());
        update(&mut state, &mut view, "continuous", true, Some(400.0), false);
        assert!(view.left_tick < 400.0 && view.left_tick + view.visible_ticks() > 400.0);
        let before = view.left_tick;
        update(&mut state, &mut view, "continuous", true, Some(700.0), true);
        assert_eq!(view.left_tick, before);
        update(&mut state, &mut view, "continuous", true, Some(999.0), false);
        assert!(view.left_tick + view.visible_ticks() <= view.span_ticks);
        assert!(view.left_tick > before);
    }
    #[test]
    fn continuous_follow_resumes_after_zoom_without_treating_it_as_a_pan() {
        let (mut state, mut view) = (State::default(), view());
        update(&mut state, &mut view, "continuous", true, Some(400.0), false);
        view.row_h *= 2.0;
        update(&mut state, &mut view, "continuous", true, Some(400.0), false);
        let before = view.left_tick;
        update(&mut state, &mut view, "continuous", true, Some(600.0), false);
        assert!(view.left_tick > before);
    }
    #[test]
    fn horizontal_zoom_keeps_its_anchor_before_continuous_follow_resumes() {
        let (mut state, mut view) = (State::default(), view());
        update(&mut state, &mut view, "continuous", true, Some(400.0), false);
        view.zoom_x(2.0, 100.0);
        let zoomed_left = view.left_tick;
        update(&mut state, &mut view, "continuous", true, Some(400.0), false);
        assert_eq!(view.left_tick, zoomed_left);
        update(&mut state, &mut view, "continuous", true, Some(420.0), false);
        assert!(view.left_tick > zoomed_left);
    }
}
