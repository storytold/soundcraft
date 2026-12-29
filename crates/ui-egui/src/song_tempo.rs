//! The Song Tempo window: listens to a clip, says its tempo, and puts the session's bars and beats on it.

use crate::SoundApp;
use crate::localization::text;
use egui::{Ui, vec2};
use serde_json::{Value, json};
use soundcraft_engine::cmd::tempo_find::{Found, find};
use soundcraft_model::{Clip, ClipId, SourceId};
use soundcraft_time::Samples;
use std::sync::mpsc;

/// How the window is set, and what was found in the clip it is about.
pub struct SongTempo {
    open: bool,
    clip: Option<ClipId>,
    session: u64,
    /// The clip as it was listened to.
    heard: Option<(Option<SourceId>, Samples, Samples)>,
    listening: Option<mpsc::Receiver<Result<Found, String>>>,
    found: Option<Found>,
    per_bar: usize,
    /// A tempo for each bar instead of one for all.
    each_bar: bool,
    /// The clip goes to the grid, else the grid to the clip.
    move_clip: bool,
    said: Option<String>,
}

impl Default for SongTempo {
    fn default() -> SongTempo {
        SongTempo {
            open: false,
            clip: None,
            session: 0,
            heard: None,
            listening: None,
            found: None,
            per_bar: 4,
            each_bar: false,
            move_clip: true,
            said: None,
        }
    }
}

/// What a clip's beats belong to: its file, and where its first sample is in it and in the session.
fn sound_of(c: &Clip) -> (Option<SourceId>, Samples, Samples) {
    (c.source(), c.source_offset(), c.start)
}

impl SongTempo {
    fn first(&self) -> Option<Samples> {
        self.found.as_ref().and_then(|f| f.beats.get(f.first).copied())
    }

    /// Makes the beat before or after the first of the bars.
    fn step_first(&mut self, by: isize) {
        if let Some(f) = &mut self.found
            && let Some(first) = f.first.checked_add_signed(by).filter(|i| *i < f.beats.len())
        {
            f.first = first;
        }
    }

    /// The beats where the clip is now.
    fn follow_clip(&mut self, now: &Clip) {
        let now = sound_of(now);
        let Some(was) = self.heard.replace(now) else { return };
        let by = (now.2 - now.1) - (was.2 - was.1);
        if let Some(f) = self.found.as_mut().filter(|_| by != 0) {
            f.beats.iter_mut().for_each(|b| *b += by);
        }
    }
}

impl SoundApp {
    /// Listens to `clip`, or the clip selected, and shows its tempo.
    pub(crate) fn open_song_tempo(&mut self, clip: Option<ClipId>) -> Result<(), String> {
        let s = self.engine.session();
        let clip = clip.or_else(|| s.edit.selected_clips.iter().copied().find(|c| crate::dialogs::audio_clip(s, *c).is_some()));
        let c = clip.and_then(|id| s.find_clip(id)).map(|(_, c)| c.clone()).filter(Clip::is_audio);
        let c = c.ok_or_else(|| text("Select the audio clip of the song first").to_owned())?;
        let (tx, listening) = mpsc::channel();
        let (session, id) = (self.engine.session_arc(), c.id);
        let listen = move || {
            let _ = tx.send(find(&session, id).map_err(|e| crate::localization::error_text(&e.to_string())));
        };
        std::thread::Builder::new().name("tempo".into()).spawn(listen).map_err(|e| e.to_string())?;
        let st = &mut self.song_tempo;
        *st = SongTempo {
            open: true,
            clip: Some(id),
            session: self.engine.session_serial(),
            heard: Some(sound_of(&c)),
            listening: Some(listening),
            per_bar: st.per_bar,
            move_clip: st.move_clip,
            ..Default::default()
        };
        Ok(())
    }

    fn follow_song_tempo(&mut self, ctx: &egui::Context) {
        let st = &mut self.song_tempo;
        let clip = st.clip.and_then(|id| self.engine.session().find_clip(id)).map(|(_, c)| c);
        let Some(clip) = clip.filter(|_| st.session == self.engine.session_serial()) else {
            st.open = false;
            st.listening = None;
            return;
        };
        if let Some(answer) = &st.listening {
            match answer.try_recv() {
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after_secs(0.03),
                done => {
                    st.listening = None;
                    match done.unwrap_or_else(|_| Err(text("Listening to the clip failed").into())) {
                        Ok(f) => (st.each_bar, st.found) = (!f.steady, Some(f)),
                        Err(why) => st.said = Some(why),
                    }
                }
            }
        }
        if st.listening.is_none() {
            st.follow_clip(clip);
        }
    }

    /// Puts the session on the tempo found: one undo step.
    fn apply_song_tempo(&mut self) -> Result<Value, String> {
        let st = &self.song_tempo;
        let f = st.found.as_ref().ok_or_else(|| text("The clip is still being listened to").to_owned())?;
        // A clip that was cut or moved to the left may have lost its first beats.
        let gone = f.beats.iter().take_while(|b| **b < 0).count();
        let mut first = f.first;
        while first < gone {
            first += st.per_bar;
        }
        let mut p = json!({"beats": f.beats[gone..], "first": first - gone, "beats_per_bar": st.per_bar});
        if !st.each_bar {
            p["bpm"] = json!(f.bpm);
        }
        if st.move_clip {
            p["clip"] = json!(f.clip.0);
        }
        let done = self.run("event.tempo_from_beats", p);
        self.song_tempo.said = Some(match &done {
            Ok(_) => text("The session is on this tempo. Play it with the click to hear whether it fits.").to_owned(),
            Err(why) => why.clone(),
        });
        done
    }
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    if !app.song_tempo.open {
        return;
    }
    app.follow_song_tempo(ctx);
    let mut open = app.song_tempo.open;
    let shown = crate::window_style::window(text("Song Tempo"))
        .id(egui::Id::unique("Song Tempo"))
        .open(&mut open)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .default_size(vec2(360.0, 260.0))
        .show(ctx, |ui| {
            ui.set_width(360.0);
            contents(app, ui);
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.song_tempo.open = open;
}

fn contents(app: &mut SoundApp, ui: &mut Ui) {
    let name = app.song_tempo.clip.and_then(|id| app.engine.session().find_clip(id)).map(|(_, c)| c.name.clone()).unwrap_or_default();
    ui.add(egui::Label::new(name).truncate());
    if app.song_tempo.listening.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(text("Listening to the clip..."));
        });
        return;
    }
    if app.song_tempo.found.is_some() {
        tempo_line(app, ui);
        ui.separator();
        choices(app, ui);
        ui.add_space(4.0);
        let apply = egui::Button::new(egui::RichText::new(text("Put the Session on This Tempo")).strong()).min_size(vec2(ui.available_width(), 26.0));
        if ui.add(apply).clicked() {
            let _ = app.apply_song_tempo();
        }
    }
    if let Some(said) = &app.song_tempo.said {
        ui.label(said);
    }
}

fn tempo_line(app: &mut SoundApp, ui: &mut Ui) {
    let st = &mut app.song_tempo;
    let Some(f) = &st.found else { return };
    let mut other = None;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("{:.2}", f.bpm)).strong().size(30.0));
        ui.label(text("BPM"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled(f.bpm < 320.0, egui::Button::new("× 2")).on_hover_text(text("Counts twice as fast")).clicked() {
                other = Some(f.doubled());
            }
            if ui.add_enabled(f.bpm > 40.0 && f.beats.len() > 4, egui::Button::new("÷ 2")).on_hover_text(text("Counts half as fast")).clicked() {
                other = Some(f.halved());
            }
        });
    });
    ui.label(if f.steady {
        text("Steady from start to end").to_owned()
    } else {
        crate::localized_format!("Varies from {a} to {b}", a = format!("{:.1}", f.range.0), b = format!("{:.1}", f.range.1))
    });
    if f.sure < 0.25 {
        ui.colored_label(ui.visuals().warn_fg_color, text("Little rhythm was heard: check it with the click"));
    }
    if other.is_some() {
        st.found = other;
    }
}

fn choices(app: &mut SoundApp, ui: &mut Ui) {
    let rate = app.engine.session().sample_rate;
    let st = &mut app.song_tempo;
    ui.horizontal(|ui| {
        let id = ui.label(text("Beats per Bar")).id;
        ui.add(egui::DragValue::new(&mut st.per_bar).range(1..=16)).labelled_by(id);
    });
    ui.horizontal(|ui| {
        ui.label(text("First Bar At"));
        if ui.button("◀").on_hover_text(text("The beat before")).clicked() {
            st.step_first(-1);
        }
        let at = rate.seconds(st.first().unwrap_or(0));
        ui.label(format!("{}{}:{:06.3}", if at < 0.0 { "-" } else { "" }, (at.abs() / 60.0) as u64, at.abs() % 60.0));
        if ui.button("▶").on_hover_text(text("The beat after")).clicked() {
            st.step_first(1);
        }
    });
    ui.add_space(4.0);
    for (each, label) in [(false, "One tempo for the whole song"), (true, "A tempo for each bar: the grid follows the players")] {
        if crate::widgets::radio(ui, st.each_bar == each, text(label)).clicked() {
            st.each_bar = each;
        }
    }
    ui.add_space(4.0);
    for (moves, label) in [(true, "Move the clip: its first bar goes to a bar line"), (false, "Move nothing: the bars go to the clip")] {
        if crate::widgets::radio(ui, st.move_clip == moves, text(label)).clicked() {
            st.move_clip = moves;
        }
    }
}

/// `ui.song_tempo`: `{clip?, open?: false closes it, per_bar?, each_bar?, move_clip?, do?: double | halve | next | previous |
/// apply}` → what the window shows.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if let Some(clip) = p.get("clip").and_then(Value::as_u64) {
        app.open_song_tempo(Some(ClipId(clip)))?;
    }
    let st = &mut app.song_tempo;
    let flag = |key: &str| p.get(key).and_then(Value::as_bool);
    st.each_bar = flag("each_bar").unwrap_or(st.each_bar);
    st.move_clip = flag("move_clip").unwrap_or(st.move_clip);
    st.open = flag("open").unwrap_or(st.open);
    st.per_bar = p.get("per_bar").and_then(Value::as_u64).map_or(st.per_bar, |n| n.clamp(1, 16) as usize);
    match p.get("do").and_then(Value::as_str) {
        Some("double") => st.found = st.found.as_ref().map(Found::doubled),
        Some("halve") => st.found = st.found.as_ref().map(Found::halved),
        Some("next") => st.step_first(1),
        Some("previous") => st.step_first(-1),
        Some("apply") => drop(app.apply_song_tempo()?),
        Some(_) => return Err("ui.song_tempo: `do` is double, halve, next, previous or apply".into()),
        None => {}
    }
    let st = &app.song_tempo;
    let found = st.found.as_ref();
    Ok(json!({
        "open": st.open, "busy": st.listening.is_some(), "bpm": found.map(|f| f.bpm), "steady": found.map(|f| f.steady),
        "beats": found.map(|f| f.beats.len()), "first": st.first(), "sure": found.map(|f| f.sure), "said": st.said,
    }))
}
