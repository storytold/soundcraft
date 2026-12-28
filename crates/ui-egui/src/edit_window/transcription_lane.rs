//! The Transcription Lane (View › Track Transcription Lane): under each audio track, what its clips say, phrase by phrase. A
//! click selects a phrase's time, a double-click corrects its words.

use super::layout::x_of;
use super::{Rect, Sense, Session, SoundApp, Stroke, Tokens, Track, TrackKind, Ui, json, pos2, regular, rgb, vec2};
use crate::localization::text;
use soundcraft_engine::cmd::transcript::{SaidInFile, of_clip};
use soundcraft_model::{ClipId, TrackId};
use soundcraft_time::Range;

pub const LANE_H: f32 = 20.0;

/// The phrase being corrected.
#[derive(Debug, Clone)]
pub struct Correction {
    clip: ClipId,
    said: SaidInFile,
    text: String,
    /// It just began: the keyboard goes to it.
    new: bool,
}

pub fn height(s: &Session, track: &Track) -> f32 {
    if track.kind == TrackKind::Audio && s.edit.flag("view.track_transcription_lane") { LANE_H } else { 0.0 }
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, track: &Track, lane: Rect, tl: Rect) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
    painter.rect_filled(lane, 0.0, t.panel_bg2);
    painter.hline(lane.x_range(), lane.min.y + 0.5, Stroke::new(1.0, t.border));
    let mut any = false;
    for clip in track.clips() {
        if x_of(&s, tl, clip.end()) < lane.min.x || x_of(&s, tl, clip.start) > lane.max.x {
            continue;
        }
        for (at, said) in of_clip(&s, clip) {
            any = true;
            let r = Rect::from_min_max(pos2(x_of(&s, tl, at.start), lane.min.y + 2.0), pos2(x_of(&s, tl, at.end) - 1.0, lane.max.y - 1.0));
            if r.max.x > lane.min.x && r.min.x < lane.max.x {
                phrase(app, ui, (track.id, clip.id), rgb(track.color), r.intersect(lane), at, said);
            }
        }
    }
    if !any {
        let hint = text("Right-click a clip, then Transcribe...");
        painter.text(lane.left_center() + vec2(6.0, 0.5), egui::Align2::LEFT_CENTER, hint, regular(10.0), t.text_dim);
    }
}

fn phrase(app: &mut SoundApp, ui: &mut Ui, (track, clip): (TrackId, ClipId), color: egui::Color32, r: Rect, at: Range, said: SaidInFile) {
    let t = Tokens::current();
    if app.correction.as_ref().is_some_and(|c| c.clip == clip && c.said == said) {
        correct(app, ui, r);
        return;
    }
    let id = ui.scope_id().with(("phrase", track.0, clip.0, said.start));
    let resp = ui.interact(r, id, Sense::CLICK);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said.text));
    let p = ui.painter().with_clip_rect(ui.clip_rect().intersect(r));
    p.rect_filled(r, 2.0, color.gamma_multiply(if resp.hovered() { 0.5 } else { 0.32 }));
    p.vline(r.min.x + 1.0, r.y_range(), Stroke::new(2.0, color));
    if r.width() > 14.0 {
        let mut job = egui::text::LayoutJob::simple_singleline(said.text.clone(), regular(11.0), t.text);
        job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 8.0);
        let words = p.layout_job(job);
        p.galley(pos2(r.min.x + 5.0, r.center().y - words.size().y * 0.5), words, t.text);
    }
    if resp.double_clicked() {
        app.correction = Some(Correction { clip, text: said.text.clone(), said, new: true });
    } else if resp.clicked() {
        let _ = app.run("edit.select", json!({"tracks": [track.0], "start": at.start, "end": at.end}));
    } else {
        resp.on_hover_text(format!("{}\n{}", said.text, text("Click: select it. Double-click: correct it")));
    }
}

fn correct(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let Some(c) = &mut app.correction else { return };
    // Wide enough to read, however short the phrase.
    let r = r.with_max_x(r.max.x.max(r.min.x + 260.0));
    let edit = egui::TextEdit::singleline(&mut c.text).font(regular(11.0)).char_limit(600);
    let resp = ui.put(r, edit).accessible_name(text("Transcribed words"));
    if std::mem::take(&mut c.new) {
        resp.request_focus();
        return;
    }
    if !resp.lost_focus() {
        return;
    }
    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
    if let Some(c) = app.correction.take()
        && !escape
        && c.text != c.said.text
    {
        let _ = app.run("clip.transcript_edit", json!({"source": c.said.source, "start": c.said.start, "text": c.text}));
    }
}
