//! The two numbers under a strip's fader: the level it is set at, and the highest peak its meter has shown since that
//! was last cleared. As published guides to mixing consoles of this layout describe them
//! (<https://www.soundonsound.com/techniques/pro-tools-metering-options>): the peak stays until it is clicked, and an
//! Alt-click clears every track's.

use super::{
    Align2, Readout, Rect, Sense, SoundApp, Stroke, Tokens, Track, Ui, commit_volume, db_text, editable_readout, inset, json,
    mixer_display_volume_db, parse_db, regular,
};
use crate::widgets::show_focus;
use serde_json::Value;

/// A linear peak as the readout shows it.
fn peak_text(peak: f32) -> String {
    db_text(if peak > 0.0 { (20.0 * peak.log10()).max(-144.0) } else { -144.0 })
}

/// Writes a level in the middle of `r`, smaller where it would not fit.
fn level(ui: &Ui, r: Rect, text: &str) {
    let ink = Tokens::current().counter_text;
    let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    let wide = p.layout_no_wrap(text.to_owned(), regular(9.0), ink).size().x > r.width() - 3.0;
    p.text(r.center(), Align2::CENTER_CENTER, text, regular(if wide { 7.5 } else { 9.0 }), ink);
}

/// Draws the volume at the left of `r` and the peak at its right, in one box parted by a line.
pub(super) fn level_readouts(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let t = Tokens::current();
    inset(ui.painter(), r, t.counter_bg);
    ui.painter().vline(r.center().x, r.y_range().shrink(3.0), Stroke::new(1.0, t.counter_text.gamma_multiply(0.4)));
    let (left, right) = r.split_left_right_at_x(r.center().x);
    let id = track.id;

    let volume = mixer_display_volume_db(app, track, id);
    let (shown, entered) = editable_readout(
        ui,
        left,
        // The level is part of the id: arming or disarming the track while a value is typed ends
        // the draft, so it never lands on a level it was not typed against.
        ui.scope_id().with(("volume-value", id.0, app.engine.on_record_level(track))),
        Readout {
            name: &crate::localized_format!("{} volume", track.name),
            display: &db_text(volume),
            edit_initial: &format!("{volume:.1}"),
            parse: parse_db,
            reset: 0.0,
            centred_pan: false,
        },
    );
    if let Some(shown) = shown {
        shown.on_hover_text(crate::localization::text("Volume"));
    }
    if let Some(db) = entered {
        commit_volume(app, id, db);
    }

    let peak = peak_text(app.meters.get(&id).map_or(0.0, |m| m.peak));
    let resp = ui.interact(right, ui.scope_id().with(("peak-value", id.0)), Sense::click());
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), crate::localized_format!("Clear peak level of {}", track.name));
        info.current_text_value = Some(peak.clone());
        info
    });
    level(ui, right, &peak);
    show_focus(ui.painter(), right, &resp);
    if resp.clicked() {
        let every = ui.input(|i| i.modifiers.alt);
        let _ = app.run("view.mix_clear_peaks", if every { json!({}) } else { json!({"track": id.0}) });
    }
    let key = if ui.ctx().os().is_mac() { "⌥" } else { "Alt+" };
    resp.on_hover_text(crate::localized_format!("Highest peak. Click: clear · {key}click: clear every track's", key = key));
}

/// `view.mix_clear_peaks`: clears the highest peak of `track`, or of every track without one.
pub(crate) fn clear_peaks(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let named = soundcraft_engine::cmd::track_param(&app.engine, "view.mix_clear_peaks", p, "track").map_err(|e| e.to_string())?;
    for (_, m) in app.meters.iter_mut().filter(|(id, _)| named.is_none_or(|n| n == **id)) {
        m.peak = 0.0;
    }
    Ok(json!({"cleared": true}))
}
