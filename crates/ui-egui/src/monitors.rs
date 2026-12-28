//! Small readouts and aids that View and Options turn on: what comes in by MIDI, video frames that were not shown, the
//! calibration of tracks to a reference level, and the place Dynamic Transport plays from.

use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, bold};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_mix::LiveMidi;
use soundcraft_model::{Session, TrackId};
use soundcraft_time::Samples;

// --- MIDI Input Display

/// "C3 100 · channel 1" of a message.
fn midi_text(m: &LiveMidi) -> String {
    let what = match m.status >> 4 {
        0x9 if m.data2 > 0 => crate::localized_format!("{note}, velocity {n}", note = soundcraft_midi::note_name(m.data1), n = m.data2),
        0x8 | 0x9 => crate::localized_format!("{note} released", note = soundcraft_midi::note_name(m.data1)),
        0xA => crate::localized_format!("{note}, pressure {n}", note = soundcraft_midi::note_name(m.data1), n = m.data2),
        0xB => format!("CC {} = {}", m.data1, m.data2),
        0xC => crate::localized_format!("Program {n}", n = u32::from(m.data1) + 1),
        0xD => crate::localized_format!("Pressure {n}", n = m.data1),
        0xE => crate::localized_format!("Pitch bend {n}", n = (i32::from(m.data2) << 7 | i32::from(m.data1)) - 8192),
        _ => return String::new(),
    };
    crate::localized_format!("{what} · channel {n}", what = what, n = m.channel() + 1)
}

/// The last MIDI message that came in, for the status bar while View › Other Displays › MIDI Input Display is on.
pub(crate) fn midi_in(app: &SoundApp, ctx: &egui::Context) -> Option<String> {
    if !app.engine.session().edit.flag("view.midi_input_display") {
        return None;
    }
    // Nothing else draws while the app is idle.
    ctx.request_repaint_after_secs(0.1);
    let last = app.midi_inputs.as_ref().and_then(|m| m.feed().activity().1);
    Some(format!("MIDI: {}", last.map_or_else(|| "–".into(), |m| midi_text(&m))))
}

// --- Dropped Video Frame Indicator

/// Counts, during one pass of playback, the frames of a movie the window went past without showing.
#[derive(Debug, Default)]
pub(crate) struct Drops {
    /// Which movie, the frame it began at, and the picture now shown.
    pass: Option<(u64, i64, usize)>,
    shown: i64,
    pub(crate) dropped: i64,
}

impl Drops {
    /// `movie` is to show its frame `wanted`; `picture` tells its pictures apart.
    fn see(&mut self, playing: bool, movie: u64, wanted: i64, picture: usize) {
        if !playing {
            // The count stays, to be read after Stop.
            self.pass = None;
            return;
        }
        match &mut self.pass {
            // Back in a loop, or another movie: another pass.
            Some((m, begin, last)) if *m == movie && wanted >= *begin + self.shown - 1 => {
                if *last != picture {
                    (*last, self.shown) = (picture, self.shown + 1);
                }
                // One frame may still be on its way.
                self.dropped = self.dropped.max(wanted - *begin - self.shown - 1);
            }
            at => {
                *at = Some((movie, wanted, picture));
                (self.shown, self.dropped) = (0, 0);
            }
        }
    }
}

/// Follows the pictures; called wherever the movie is drawn.
pub(crate) fn follow_video(app: &mut SoundApp, movie: u64, wanted: i64, picture: usize) {
    let playing = app.is_playing();
    app.video_drops.see(playing, movie, wanted, picture);
}

pub(crate) fn draw_drops(app: &SoundApp, painter: &egui::Painter, img: Rect) {
    if !app.engine.session().edit.flag("view.dropped_video_frame_indicator") {
        return;
    }
    let n = app.video_drops.dropped;
    let color = if n > 0 { Color32::from_rgb(235, 60, 50) } else { Color32::from_rgb(70, 200, 90) };
    let said = crate::localized_format!("{n} dropped", n = n);
    let words = painter.layout_no_wrap(said, bold(12.0), Color32::WHITE);
    let r = Rect::from_min_size(pos2(img.max.x - words.size().x - 32.0, img.min.y + 8.0), words.size() + vec2(24.0, 6.0));
    painter.rect_filled(r, 3.0, Color32::from_black_alpha(190));
    painter.circle_filled(pos2(r.min.x + 9.0, r.center().y), 4.0, color);
    painter.galley(pos2(r.min.x + 18.0, r.min.y + 3.0), words, Color32::WHITE);
}

// --- Calibration Mode

const REFERENCE: &str = "calibration.reference";

pub(crate) fn reference(s: &Session) -> f64 {
    s.edit.value(REFERENCE, -18.0)
}

/// In place of a strip's kind, how far its level is from the reference: play a test tone and turn the trim until it says 0. A
/// click chooses the reference.
pub(crate) fn calibration(app: &mut SoundApp, ui: &mut Ui, id: TrackId, name: &str, r: Rect) {
    let t = Tokens::current();
    let to = reference(app.engine.session());
    let peak = app.meters.get(&id).map_or(0.0, |m| m.level.iter().copied().fold(0.0f32, f32::max));
    let off = (peak > 1e-4).then(|| 20.0 * f64::from(peak).log10() - to);
    let (said, color) = match off {
        None => ("–".to_owned(), t.text_dim),
        Some(d) if d.abs() < 0.25 => ("● 0.0".to_owned(), t.meter_green),
        Some(d) => (format!("{} {:.1}", if d > 0.0 { "▲" } else { "▼" }, d.abs()), t.meter_yellow),
    };
    ui.painter().text(r.center(), Align2::CENTER_CENTER, &said, bold(10.0), color);
    let resp = ui.interact(r, ui.scope_id().with(("calibration", id.0)), Sense::click());
    let title = crate::localized_format!("{track}, from {db} dBFS", track = name, db = format!("{to:.0}"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{title}: {said}")));
    egui::Popup::menu(&resp).show(|ui| {
        ui.label(text("Reference level"));
        for db in [-14.0, -16.0, -18.0, -20.0, -24.0] {
            if ui.selectable_label((to - db).abs() < 0.01, format!("{db:.0} dBFS")).clicked() {
                let _ = app.run("mix.calibration_reference", json!({"db": db}));
            }
        }
    });
    resp.on_hover_text(format!("{title}\n{}", text("Play a test tone and turn the input trim until it says 0. Click: reference level")));
}

// --- Dynamic Transport

const PLAY_FROM: &str = "dynamic_transport.start";

/// Where Play begins with Options › Dynamic Transport on, whatever is selected.
pub(crate) fn play_start(s: &Session) -> Option<Samples> {
    s.edit.flag("options.dynamic_transport").then(|| s.edit.value(PLAY_FROM, 0.0).max(0.0) as Samples)
}

/// The play marker over the rulers: a flag to drag, and its line.
pub(crate) fn play_marker(app: &mut SoundApp, ui: &mut Ui, rulers: Rect, x_of: impl Fn(Samples) -> f32, at_of: impl Fn(f32) -> Samples) {
    let Some(at) = play_start(app.engine.session()) else { return };
    let color = Color32::from_rgb(70, 170, 255);
    let x = x_of(at);
    let grip = Rect::from_center_size(pos2(x, rulers.max.y - 7.0), vec2(16.0, 14.0));
    let id = ui.scope_id().with("play-marker");
    // The bare place under the numbers of the first ruler is grabbed elsewhere: only the flag is this one's.
    let resp = ui.interact(grip.intersect(rulers), id, Sense::drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, text("Play start marker")));
    let p = ui.painter().with_clip_rect(rulers);
    p.vline(x, rulers.y_range(), Stroke::new(1.5, color));
    let (top, tip) = (grip.min.y, grip.max.y);
    let flag = vec![pos2(x - 7.0, top), pos2(x + 7.0, top), pos2(x + 7.0, top + 6.0), pos2(x, tip), pos2(x - 7.0, top + 6.0)];
    p.add(egui::Shape::convex_polygon(flag, color, Stroke::new(1.0, if resp.hovered() || resp.dragged() { Color32::WHITE } else { Color32::BLACK })));
    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let _ = app.run("transport.play_marker", json!({"at": at_of(pos.x).max(0)}));
    }
    resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal).on_hover_text(text("Play starts here: drag it"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use soundcraft_time::Range;

    #[test]
    fn messages_are_said_in_words() {
        let _english = crate::localization::enter(crate::localization::Language::English);
        let m = |status, data1, data2| midi_text(&LiveMidi { status, data1, data2, ..LiveMidi::default() });
        assert_eq!(m(0x90, 60, 100), format!("{}, velocity 100 · channel 1", soundcraft_midi::note_name(60)));
        assert_eq!(m(0xB2, 7, 90), "CC 7 = 90 · channel 3");
        assert_eq!(m(0xE0, 0, 64), "Pitch bend 0 · channel 1");
    }

    #[test]
    fn frames_passed_over_are_counted_and_late_ones_are_not() {
        let mut d = Drops::default();
        // Every picture, one frame late.
        (0..50).for_each(|n| d.see(true, 1, n, (n - 1).max(0) as usize));
        assert_eq!(d.dropped, 0);
        // Ten frames go by with the same picture.
        (50..60).for_each(|n| d.see(true, 1, n, 48));
        (60..70).for_each(|n| d.see(true, 1, n, n as usize));
        assert!((8..=10).contains(&d.dropped), "{}", d.dropped);
        d.see(false, 1, 70, 69);
        assert!(d.dropped > 0, "it can be read after Stop");
        d.see(true, 1, 0, 0);
        assert_eq!(d.dropped, 0);
    }

    #[test]
    fn dynamic_transport_plays_from_its_marker_whatever_is_selected() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("edit.select", json!({"start": 96_000, "end": 192_000})).unwrap();
        app.run("transport.play_marker", json!({"at": 24_000})).unwrap();
        assert_eq!(play_start(app.engine.session()), None);
        app.play_from_selection();
        assert_eq!(app.position(), 96_000);
        app.stop_play();
        app.run("options.dynamic_transport", json!({"value": true})).unwrap();
        app.play_from_selection();
        assert_eq!(app.position(), 24_000);
        assert_eq!(app.engine.session().edit.selection, Range::new(96_000, 192_000));
    }
}
