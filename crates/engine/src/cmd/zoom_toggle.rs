//! Zoom Toggle: zoom in on the edit selection, then back out to the view before. Cancel Zoom Toggle turns it off
//! and keeps the current view. The heights it fits tracks to are view state ([`crate::ZoomFit`]); each track
//! keeps its own height in the document.
use super::view::{MAX_SPP, MIN_SPP};
use super::{CommandSpec, always, f64_or};
use soundcraft_model::{TrackHeight, ZoomToggle};
use soundcraft_time::MAX_POSITION;

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "view.zoom_toggle", "Zoom Toggle", [], None, "{width_px?: 1200, height_px?: 600}", always, toggle),
        cmd!(noundo "view.zoom_toggle_cancel", "Cancel Zoom Toggle", [], Some("Alt+Shift+E"), "{}", always, cancel),
    ]
}

/// Keep the fitted view and persist its heights across existing Undo history.
fn cancel(e: &mut Engine, _: &Value) -> Result<Value> {
    if e.session().edit.zoom_toggle.is_none() {
        return Ok(json!({"on": false, "canceled": false}));
    }

    let heights: Vec<_> =
        e.session().tracks.iter().filter_map(|track| e.zoom_fit.shown.get(&track.id).map(|height| (track.id, track.height, *height))).collect();
    {
        let s = e.session_mut();
        s.edit.zoom_toggle = None;
        for (id, _, height) in &heights {
            if let Some(track) = s.track_mut(*id) {
                track.height = *height;
            }
        }
    }
    e.preserve_track_heights_in_history(&heights);
    e.zoom_fit.before.clear();
    e.zoom_fit.round.clear();
    Ok(json!({"on": false, "canceled": true}))
}

fn toggle(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some(back) = e.session_mut().edit.zoom_toggle.take() {
        let fit = &mut e.zoom_fit;
        fit.shown = std::mem::take(&mut fit.before);
        fit.round.clear();
        let s = e.session_mut();
        s.edit.zoom.samples_per_px = back.samples_per_px.clamp(MIN_SPP, MAX_SPP);
        s.edit.zoom.scroll = back.scroll.clamp(0, MAX_POSITION);
        // A toggle set on the document directly (sessions open with it off) may list heights to go back to.
        for t in &mut s.tracks {
            t.height = back.heights.iter().find(|(id, _)| *id == t.id).map_or(t.height, |(_, h)| *h);
        }
        return Ok(json!({"on": false}));
    }
    let s = e.session();
    let fitted: Vec<_> = s.tracks.iter().filter(|t| !t.hidden && s.edit.selected_tracks.contains(&t.id)).map(|t| t.id).collect();
    // Rows sit 1 point apart.
    let each = f64_or(p, "height_px", 600.0) / fitted.len().max(1) as f64 - 1.0;
    let fit = match e.prefs.choice("zoom_toggle_height") {
        1 => TrackHeight::Large,
        2 => TrackHeight::Extreme,
        _ => TrackHeight::Fit(each.clamp(16.0, f64::from(u16::MAX)) as u16),
    };
    let fitted = if e.prefs.choice("zoom_toggle_height") == 3 { Vec::new() } else { fitted };
    let (sideways, clear) = (e.prefs.on("zoom_toggle_horizontal"), e.prefs.on("zoom_toggle_clears"));
    let zf = &mut e.zoom_fit;
    zf.before.clone_from(&zf.shown);
    zf.shown.extend(fitted.iter().map(|id| (*id, fit)));
    zf.round = fitted;
    let s = e.session_mut();
    let (r, z) = (s.edit.selection, &mut s.edit.zoom);
    s.edit.zoom_toggle = Some(ZoomToggle { samples_per_px: z.samples_per_px, scroll: z.scroll, heights: Vec::new() });
    if !r.is_empty() && sideways {
        z.samples_per_px = (r.len() as f64 / f64_or(p, "width_px", 1200.0).max(100.0)).clamp(MIN_SPP, MAX_SPP);
        z.scroll = r.start;
    }
    if clear {
        s.edit.selection = soundcraft_time::Range::point(r.start);
    }
    Ok(json!({"on": true}))
}

#[cfg(test)]
mod tests {
    use super::TrackHeight::{Fit, Large, Medium};
    use super::*;
    use soundcraft_model::TrackId;
    use soundcraft_time::Samples;

    fn engine(select: Value) -> Engine {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 3})).unwrap();
        e.execute("view.zoom_set", &json!({"samples_per_px": 500.0})).unwrap();
        e.execute("view.scroll", &json!({"to": 1000})).unwrap();
        e.execute("edit.select", &select).unwrap();
        e
    }

    fn view(e: &Engine) -> (f64, Samples, Vec<TrackHeight>) {
        let s = e.session();
        (s.edit.zoom.samples_per_px, s.edit.zoom.scroll, s.tracks.iter().map(|t| e.shown_height(t)).collect())
    }

    #[test]
    fn the_selection_fills_the_window_and_toggling_again_goes_back() {
        let mut e = engine(json!({"tracks": ["Audio 1", "Audio 3"], "start": 48_000, "end": 96_000}));
        let steps = e.undo_history().len();
        assert_eq!(e.execute("view.zoom_toggle", &json!({"width_px": 1000.0, "height_px": 500.0})).unwrap(), json!({"on": true}));
        assert_eq!(view(&e), (48.0, 48_000, vec![Fit(249), Medium, Fit(249)]));
        e.execute("view.zoom_in", &json!({})).unwrap();
        e.execute("track.height", &json!({"tracks": ["Audio 2"], "height": "large"})).unwrap();
        assert_eq!(e.execute("view.zoom_toggle", &json!({})).unwrap(), json!({"on": false}));
        assert_eq!(view(&e), (500.0, 1000, vec![Medium, Large, Medium]));
        assert_eq!(e.undo_history().len(), steps + 1);
        e.execute("edit.select", &json!({"tracks": ["Audio 2"], "start": 5000})).unwrap();
        e.execute("view.zoom_toggle", &json!({"height_px": 300.0})).unwrap();
        assert_eq!(view(&e), (500.0, 1000, vec![Medium, Fit(299), Medium]));
    }

    #[test]
    fn cancel_keeps_the_zoomed_view_and_the_next_toggle_zooms_in_again() {
        let mut e = engine(json!({"tracks": ["Audio 1", "Audio 3"], "start": 48_000, "end": 96_000}));
        e.mark_clean();
        let inactive_revision = e.revision;
        assert_eq!(e.execute("view.zoom_toggle_cancel", &json!({})).unwrap(), json!({"on": false, "canceled": false}));
        assert_eq!(e.revision, inactive_revision, "cancel without an active toggle is a no-op");
        assert!(!e.is_dirty());

        let undo_steps = e.undo_history().len();
        e.execute("view.zoom_toggle", &json!({"width_px": 1000.0, "height_px": 500.0})).unwrap();
        assert!(!e.is_dirty(), "starting Zoom Toggle changes only the view");
        let [first_fitted, last_fitted] = [0, 2].map(|index| e.zoom_fit.shown[&e.session().tracks[index].id]);
        let zoomed = view(&e);
        assert_eq!(e.execute("view.zoom_toggle_cancel", &json!({})).unwrap(), json!({"on": false, "canceled": true}));
        assert_eq!(e.session().edit.zoom_toggle, None);
        assert_eq!(view(&e), zoomed, "cancel keeps the view Zoom Toggle zoomed in to");
        assert_eq!(e.session().tracks[0].height, first_fitted);
        assert_eq!(e.session().tracks[2].height, last_fitted);
        assert!(e.is_dirty(), "keeping fitted heights changes the saved document");
        assert_eq!(e.undo_history().len(), undo_steps, "Cancel remains a non-undoable view command");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cancelled.scraft");
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let mut reopened = Engine::default();
        crate::io::open_session(&mut reopened, &path).unwrap();
        assert_eq!(reopened.session().tracks[0].height, first_fitted);
        assert_eq!(reopened.session().tracks[2].height, last_fitted);
        assert!(!reopened.is_dirty());

        let inactive_revision = e.revision;
        assert_eq!(e.execute("view.zoom_toggle_cancel", &json!({})).unwrap(), json!({"on": false, "canceled": false}));
        assert_eq!(e.revision, inactive_revision, "cancel after finishing also changes nothing");
        assert_eq!(view(&e), zoomed);
        e.execute("view.zoom_set", &json!({"samples_per_px": 200.0})).unwrap();
        assert_eq!(e.execute("view.zoom_toggle", &json!({"width_px": 1000.0, "height_px": 500.0})).unwrap(), json!({"on": true}));
        e.execute("view.zoom_toggle", &json!({})).unwrap();
        assert_eq!(view(&e), (200.0, 48_000, zoomed.2), "the toggle goes back to the view it saw after the cancel");
        let spec = crate::cmd::command_specs().iter().find(|c| c.id == "view.zoom_toggle_cancel").unwrap();
        assert_eq!(spec.shortcut, Some("Alt+Shift+E"));
    }

    #[test]
    fn hostile_sizes_and_stored_views_stay_in_range() {
        let mut e = engine(json!({"tracks": ["Audio 1"], "start": 0, "end": MAX_POSITION}));
        e.execute("view.zoom_toggle", &json!({"width_px": -5.0, "height_px": 1e300})).unwrap();
        assert_eq!((view(&e).0, view(&e).2[0]), (1_000_000.0, Fit(u16::MAX)));
        e.execute("view.zoom_toggle", &json!({})).unwrap();
        e.execute("view.zoom_toggle", &json!({"width_px": "wide", "height_px": -1.0})).unwrap();
        assert_eq!(view(&e).2[0], Fit(16));
        let audio_1 = e.session().tracks[0].id;
        let heights = vec![(TrackId(9999), TrackHeight::Jumbo), (audio_1, Fit(0))];
        e.session_mut().edit.zoom_toggle = Some(ZoomToggle { samples_per_px: -1.0, scroll: Samples::MIN, heights });
        e.execute("view.zoom_toggle", &json!({})).unwrap();
        assert_eq!(view(&e), (0.25, 0, vec![Fit(0), Medium, Medium]));
        assert_eq!(Fit(0).points(), 16.0);
    }
}
