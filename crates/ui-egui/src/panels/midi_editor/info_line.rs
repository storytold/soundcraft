//! The line over the notes with the selected notes' values, each of which can be dragged or typed. With several notes
//! selected it shows the first one's, and a change moves them all by as much.

use super::properties::pitch_of;
use crate::SoundApp;
use crate::localization::text;
use egui::{DragValue, Ui};
use serde_json::{Value, json};
use soundcraft_midi::Note;
use soundcraft_model::ClipId;
use soundcraft_time::{BarBeat, TICKS_PER_QUARTER, TempoMap};

const STEP: &str = "midi-info-line";

/// `bar|beat|ticks` of a tick of the session.
pub(super) fn place_text(tempo: &TempoMap, tick: i64) -> String {
    let b = tempo.bar_beat_at_tick(tick);
    format!("{}|{}|{:03}", b.bar, b.beat, b.tick)
}

/// The numbers in `typed`, whatever stands between them.
fn numbers(typed: &str) -> Vec<i64> {
    typed.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
}

fn place_of(tempo: &TempoMap, typed: &str) -> Option<i64> {
    let n = numbers(typed);
    // A session can number a bar of its lead-in below 0.
    let bar = if typed.trim_start().starts_with('-') { -*n.first()? } else { *n.first()? };
    Some(tempo.tick_at_bar_beat(BarBeat { bar, beat: n.get(1).copied().unwrap_or(1), tick: n.get(2).copied().unwrap_or(0) }))
}

/// A length as quarter notes and ticks.
fn length_text(ticks: i64) -> String {
    format!("{}|{:03}", ticks / TICKS_PER_QUARTER, ticks % TICKS_PER_QUARTER)
}

fn length_of(typed: &str) -> Option<i64> {
    let n = numbers(typed);
    Some(n.first()?.saturating_mul(TICKS_PER_QUARTER).saturating_add(n.get(1).copied().unwrap_or(0)))
}

/// Runs `command` on the selection as a part of one undo step, and follows the notes.
fn run(app: &mut SoundApp, cid: ClipId, command: &str, mut params: Value) {
    if app.midi.selected.is_empty() {
        return;
    }
    params["clip"] = json!(cid.0);
    params["indices"] = json!(app.midi.selected);
    match app.engine.execute_merged(command, &params, STEP) {
        Ok(reply) => {
            if let Ok(indices) = serde_json::from_value::<Vec<usize>>(reply["indices"].clone()) {
                app.midi.selected = indices;
            } else {
                app.midi.follow_moves(&reply);
            }
        }
        Err(e) => app.show_command_error(command, &e),
    }
    super::others::also(app, command, &params, STEP);
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    let s = app.engine.session_arc();
    let Some((_, clip)) = s.find_clip(cid) else { return };
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let first: Option<Note> = super::clip_notes(&s, cid)
        .and_then(|notes| app.midi.selected.iter().filter_map(|&i| notes.get(i)).min_by_key(|n| (n.start, n.pitch)).copied());
    let Some(n) = first else {
        ui.weak(text("Select notes to see and change their values here"));
        return;
    };
    let grid = super::grid_ticks_of(app) as f64;
    let mut ended = false;
    let mut field = |ui: &mut Ui, label: &str, value: DragValue<'_>| {
        let name = ui.label(egui::RichText::new(label).small()).id;
        let resp = ui.add(value).labelled_by(name);
        ended |= resp.drag_stopped() || resp.lost_focus();
        ui.add_space(6.0);
        resp.changed()
    };
    let (tempo, tempo2) = (s.tempo.clone(), s.tempo.clone());
    let mut start = base.saturating_add(n.start);
    let shown = DragValue::new(&mut start)
        .speed(grid / 12.0)
        .range(base..=i64::MAX)
        .custom_formatter(move |t, _| place_text(&tempo, t as i64))
        .custom_parser(move |t| place_of(&tempo2, t).map(|t| t as f64));
    if field(ui, text("Start"), shown) {
        run(app, cid, "midi.notes_move", json!({"ticks": start - base - n.start}));
    }
    let mut length = n.length;
    let shown = DragValue::new(&mut length)
        .speed(grid / 12.0)
        .range(1..=i64::MAX)
        .custom_formatter(|t, _| length_text(t as i64))
        .custom_parser(|t| length_of(t).map(|t| t as f64));
    if field(ui, text("Length"), shown) {
        run(app, cid, "midi.notes_set", json!({"length_add": length - n.length}));
    }
    let mut pitch = i64::from(n.pitch);
    let shown =
        DragValue::new(&mut pitch).speed(0.15).range(0..=127).custom_formatter(|p, _| soundcraft_midi::note_name(p as u8)).custom_parser(pitch_of);
    if field(ui, text("Pitch"), shown) {
        run(app, cid, "midi.notes_move", json!({"semitones": pitch - i64::from(n.pitch)}));
    }
    let mut velocity = i64::from(n.velocity);
    if field(ui, text("Velocity"), DragValue::new(&mut velocity).speed(0.5).range(1..=127)) {
        run(app, cid, "midi.notes_velocity", json!({"add": velocity - i64::from(n.velocity)}));
    }
    let mut release = soundcraft_midi::release_velocity(&n);
    if field(ui, text("Release Velocity"), DragValue::new(&mut release).speed(0.5).range(0..=127)) {
        run(app, cid, "midi.notes_set", json!({"release_velocity": release}));
    }
    let mut channel = n.channel.saturating_add(1);
    if field(ui, text("Channel"), DragValue::new(&mut channel).speed(0.1).range(1..=16)) {
        run(app, cid, "midi.notes_set", json!({"channel": channel - 1}));
    }
    if ended && app.engine.merge_key() == Some(STEP) {
        app.engine.end_merge();
    }
    let count = app.midi.selected.len() + app.midi.others.count();
    if count > 1 {
        ui.weak(crate::localized_format!("{count} notes: a change applies to all of them", count = count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_and_a_length_are_typed_as_they_are_shown() {
        let tempo = TempoMap::default();
        for tick in [0, 960, 960 * 7 + 13] {
            assert_eq!(place_of(&tempo, &place_text(&tempo, tick)), Some(tick));
            assert_eq!(length_of(&length_text(tick)), Some(tick));
        }
        let mut renumbered = tempo.clone();
        renumbered.set_first_bar(-2);
        for tick in [0, 960 * 5, 960 * 40] {
            assert_eq!(place_of(&renumbered, &place_text(&renumbered, tick)), Some(tick));
        }
        assert_eq!(place_of(&tempo, "3"), Some(960 * 8), "a bar alone is its start");
        assert_eq!(length_of("2"), Some(1920));
        assert_eq!((place_of(&tempo, "x"), length_of("")), (None, None));
    }
}
