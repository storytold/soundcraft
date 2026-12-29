//! Window › Transcript: the words of the whole session in one list. A click goes to a phrase, a double-click corrects it,
//! and the one being heard is lit while the session plays.

use crate::SoundApp;
use crate::localization::text;
use crate::theme::Tokens;
use egui::{Button, RichText, vec2};
use serde_json::json;
use soundcraft_engine::cmd::transcript::{SaidInFile, of_clip};
use soundcraft_model::{ClipId, TrackId};
use soundcraft_time::{Range, TimeFormat};

struct Line {
    track: TrackId,
    track_name: String,
    clip: ClipId,
    at: Range,
    time: String,
    said: SaidInFile,
    /// In small letters, to search in.
    small: String,
}

#[derive(Default)]
pub(crate) struct TranscriptWindow {
    /// The phrases, as of this revision.
    lines: Option<(u64, u64, Vec<Line>)>,
    search: String,
    /// The phrase being corrected: its clip and where it starts in the file, and the text.
    editing: Option<(ClipId, i64, String, bool)>,
    follow: bool,
    lit: Option<usize>,
}

fn lines(app: &SoundApp) -> Vec<Line> {
    let s = app.engine.session();
    let mut out: Vec<Line> = s
        .tracks
        .iter()
        .flat_map(|t| t.clips().iter().map(move |c| (t, c)))
        .flat_map(|(t, c)| of_clip(s, c).into_iter().map(move |(at, said)| (t, c.id, at, said)))
        .map(|(t, clip, at, said)| Line {
            track: t.id,
            track_name: t.name.clone(),
            clip,
            at,
            time: s.format_position(at.start, TimeFormat::MinSecs),
            small: said.text.to_lowercase(),
            said,
        })
        .collect();
    out.sort_by_key(|l| (l.at.start, l.track.0));
    out
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_transcript;
    if !open {
        return;
    }
    let as_of = (app.engine.session_serial(), app.engine.revision);
    if app.transcript.lines.as_ref().is_none_or(|(serial, revision, _)| (*serial, *revision) != as_of) {
        app.transcript.lines = Some((as_of.0, as_of.1, lines(app)));
    }
    let window = crate::window_style::window(text("Transcript"))
        .id(egui::Id::unique("Transcript"))
        .default_pos(ctx.content_rect().center() - egui::vec2(260.0, 210.0));
    let shown = window.open(&mut open).default_size(vec2(520.0, 420.0)).show(ctx, |ui| body(app, ui));
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_transcript = open;
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui) {
    let Some((serial, revision, all)) = app.transcript.lines.take() else { return };
    ui.horizontal(|ui| {
        let search = egui::TextEdit::singleline(&mut app.transcript.search).hint_text(text("Search the words")).desired_width(180.0);
        ui.add(search).accessible_name(text("Search the words"));
        ui.checkbox(&mut app.transcript.follow, text("Follow playback"));
        if ui.button(text("Transcribe...")).on_hover_text(text("The selected clip")).clicked() {
            app.open_transcribe(None);
        }
        if ui.add_enabled(!all.is_empty(), Button::new(text("Copy the text"))).clicked() {
            ui.ctx().copy_text(all.iter().map(|l| l.said.text.as_str()).collect::<Vec<_>>().join("\n"));
        }
        if app.services.pick_save.is_some()
            && ui
                .add_enabled(!all.is_empty(), Button::new(text("Export...")))
                .on_hover_text(text("Subtitles (.srt), lyrics (.lrc) or text (.txt)"))
                .clicked()
        {
            export(app, &all);
        }
    });
    ui.separator();
    if all.is_empty() {
        ui.label(text("Nothing is transcribed yet. Select an audio clip, then choose Transcribe..."));
    }
    let position = app.engine.transport.position;
    let heard = app.is_playing().then(|| all.iter().position(|l| l.at.start <= position && position < l.at.end)).flatten();
    let moved = heard.is_some() && heard != app.transcript.lit;
    app.transcript.lit = heard;
    let search = app.transcript.search.trim().to_lowercase();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (i, line) in all.iter().enumerate().filter(|(_, l)| search.is_empty() || l.small.contains(&search)) {
            let r = row(app, ui, line, heard == Some(i));
            if moved && heard == Some(i) && app.transcript.follow {
                r.scroll_to_me(Some(egui::Align::Center));
            }
        }
    });
    // (a correction made in this pass changed the revision, so the next one reads them again)
    app.transcript.lines = Some((serial, revision, all));
}

fn row(app: &mut SoundApp, ui: &mut egui::Ui, line: &Line, lit: bool) -> egui::Response {
    let t = Tokens::current();
    let editing = app.transcript.editing.as_ref().is_some_and(|(clip, start, ..)| *clip == line.clip && *start == line.said.start);
    let shown = ui.horizontal(|ui| {
        ui.label(RichText::new(&line.time).monospace().small().color(t.text_dim));
        ui.label(RichText::new(&line.track_name).small().color(t.text_dim));
        if editing {
            correct(app, ui, line);
            return;
        }
        let words = Button::selectable(lit, RichText::new(&line.said.text)).wrap();
        let resp = ui.add(words).on_hover_text(text("Click: go to it. Double-click: correct it"));
        if resp.double_clicked() {
            app.transcript.editing = Some((line.clip, line.said.start, line.said.text.clone(), true));
        } else if resp.clicked() {
            let _ = app.run("edit.select", json!({"tracks": [line.track.0], "start": line.at.start, "end": line.at.end}));
            let _ = app.run("transport.locate", json!({"at": line.at.start}));
        }
    });
    shown.response
}

fn correct(app: &mut SoundApp, ui: &mut egui::Ui, line: &Line) {
    let Some((_, _, words, new)) = &mut app.transcript.editing else { return };
    let resp = ui.add(egui::TextEdit::singleline(words).char_limit(600).desired_width(f32::INFINITY)).accessible_name(text("Transcribed words"));
    if std::mem::take(new) {
        resp.request_focus();
        return;
    }
    if !resp.lost_focus() {
        return;
    }
    let kept = !ui.input(|i| i.key_pressed(egui::Key::Escape));
    if let Some((_, _, words, _)) = app.transcript.editing.take()
        && kept
        && words != line.said.text
    {
        let _ = app.run("clip.transcript_edit", json!({"source": line.said.source, "start": line.said.start, "text": words}));
    }
}

fn export(app: &mut SoundApp, all: &[Line]) {
    let name = soundcraft_engine::io::sanitize_name(&app.engine.session().name);
    let Some(path) = app.services.pick_save.as_ref().and_then(|pick| pick(text("Export..."), std::path::Path::new(&format!("{name}.srt")))) else {
        return;
    };
    let path = if path.extension().is_none() { path.with_extension("srt") } else { path };
    let mut clips: Vec<u64> = all.iter().map(|l| l.clip.0).collect();
    clips.sort_unstable();
    clips.dedup();
    let said = match app.run("file.export_transcript", json!({"path": path, "clips": clips})) {
        Ok(_) => crate::localized_format!("Written to {path}", path = path.display()),
        Err(why) => why,
    };
    app.ui.say(said);
}
