//! The Score Editor's keys, read before the session's: what they do is on the buttons and in their tips.
//!
//! 1 to 6 are the values from a whole note to a thirty-second, `.` dots, T makes thirds. The arrows move the selected notes (up and
//! down by semitones, with Shift along the key, with Ctrl by octaves; left and right with Shift in time) or go to the next one.
//! With the pencil, A to G write the note nearest the last one, and 0 goes on without one.

use super::sheet::put;
use super::{ScoreEditor, Tool, note, on_selected, ticks};
use crate::SoundApp;
use egui::{Context, Key, Modifiers};
use serde_json::json;
use soundcraft_engine::score::{Head, NoteRef};

const VALUES: [(Key, u32); 6] = [(Key::Num1, 1), (Key::Num2, 2), (Key::Num3, 4), (Key::Num4, 8), (Key::Num5, 16), (Key::Num6, 32)];
const LETTERS: [(Key, u8); 7] = [(Key::C, 0), (Key::D, 1), (Key::E, 2), (Key::F, 3), (Key::G, 4), (Key::A, 5), (Key::B, 6)];

pub(crate) fn handle(app: &mut SoundApp, ctx: &Context) {
    let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
    const NONE: Modifiers = Modifiers::NONE;
    // First, as a value typed after it is for the notes to be written.
    if pressed(NONE, Key::N) {
        app.score.tool = if app.score.tool == Tool::Write { Tool::Select } else { Tool::Write };
    }
    if let Some((_, part)) = VALUES.into_iter().find(|v| pressed(NONE, v.0)) {
        value(app, part);
    }
    if pressed(NONE, Key::Period) {
        app.score.dotted = !app.score.dotted;
        app.score.triplet = false;
        lengthen(app);
    }
    if pressed(NONE, Key::T) {
        app.score.triplet = !app.score.triplet;
        app.score.dotted = false;
        lengthen(app);
    }
    if pressed(NONE, Key::Delete) || pressed(NONE, Key::Backspace) {
        delete(app);
    }
    if (app.score.tool != Tool::Select || !app.score.selected.is_empty()) && crate::framework::take_escape(ctx) {
        app.score.tool = Tool::Select;
        app.score.selected.clear();
    }
    if pressed(Modifiers::COMMAND, Key::A) {
        let all = app.score.shown.places.values().filter_map(|p| Some(p.head.as_ref()?.note));
        let mut all: Vec<NoteRef> = all.collect();
        all.sort_unstable();
        all.dedup();
        app.score.selected = all;
    }
    for (key, by) in [(Key::ArrowUp, 1i64), (Key::ArrowDown, -1)] {
        if pressed(Modifiers::COMMAND, key) {
            transpose(app, by * 12);
        } else if pressed(Modifiers::SHIFT, key) {
            along_key(app, by);
        } else if pressed(NONE, key) {
            transpose(app, by);
        }
    }
    for (key, by) in [(Key::ArrowRight, 1i64), (Key::ArrowLeft, -1)] {
        if pressed(Modifiers::SHIFT, key) {
            let step = ticks(app.score.length());
            on_selected(app, "midi.notes_move", &json!({"ticks": by * step}));
        } else if pressed(NONE, key) {
            go(app, by > 0);
        }
    }
    if app.score.tool == Tool::Write {
        if let Some((_, step)) = LETTERS.into_iter().find(|l| pressed(NONE, l.0)) {
            letter(app, step);
        }
        if pressed(NONE, Key::Num0) {
            let length = app.score.length();
            if let Some(c) = &mut app.score.caret {
                c.2 += length;
            }
        }
    }
}

/// Chooses a value; selected notes take it, unless notes are being written.
pub(super) fn value(app: &mut SoundApp, part: u32) {
    app.score.part = part;
    lengthen(app);
}

pub(super) fn lengthen(app: &mut SoundApp) {
    if app.score.tool == Tool::Select && !app.score.selected.is_empty() {
        let length = ticks(app.score.length());
        on_selected(app, "midi.notes_set", &json!({"length_ticks": length}));
    }
}

pub(super) fn delete(app: &mut SoundApp) {
    on_selected(app, "midi.note_delete", &json!({}));
    app.score.selected.clear();
}

pub(super) fn transpose(app: &mut SoundApp, semitones: i64) {
    if app.score.selected.is_empty() {
        return;
    }
    on_selected(app, "midi.notes_move", &json!({"semitones": semitones}));
    hear(app);
}

/// The selected notes a letter up or down, with the key's signs. Each goes its own way, so each is a command.
fn along_key(app: &mut SoundApp, by: i64) {
    let heads = heads(&app.score);
    let mut on = app.score.selected.clone();
    // From the last, so that a note put elsewhere in its clip leaves the others where they are.
    on.sort_unstable();
    for n in on.into_iter().rev() {
        let Some((h, bar)) = heads.iter().find(|(h, _)| h.note == n) else { continue };
        let key = app.score.shown.score.bars.get(*bar).map(|b| b.key).unwrap_or_default();
        let step = i64::from(h.step) + by;
        let letter = step.rem_euclid(7) as u8;
        let octave = i64::from(h.octave) + step.div_euclid(7);
        let pitch = natural(letter, octave) + i64::from(key.alters(letter));
        super::run(app, "midi.notes_set", &json!({"clip": n.clip.0, "indices": [n.index], "pitch": pitch.clamp(0, 127)}), Some("selected"));
    }
    app.engine.end_merge();
    hear(app);
}

fn natural(letter: u8, octave: i64) -> i64 {
    (octave + 1) * 12 + [0, 2, 4, 5, 7, 9, 11].get(usize::from(letter)).copied().unwrap_or(0)
}

/// The heads on the page that start a note, in time, with their measures.
fn heads(ed: &ScoreEditor) -> Vec<(Head, usize)> {
    let mut all: Vec<_> =
        ed.shown.places.values().filter_map(|p| Some((p.part, p.start, p.staff, p.head.clone().filter(|h| !h.tie_stop)?, p.bar))).collect();
    all.sort_by_key(|(part, start, staff, h, _)| (*part, *start, *staff, std::cmp::Reverse(h.pitch)));
    all.into_iter().map(|(_, _, _, h, bar)| (h, bar)).collect()
}

/// Chooses the note after the selected ones, or the one before.
fn go(app: &mut SoundApp, on: bool) {
    let heads = heads(&app.score);
    let chosen = |h: &(Head, usize)| app.score.selected.contains(&h.0.note);
    let to = if on {
        heads.iter().rposition(chosen).map_or(0, |k| (k + 1).min(heads.len().saturating_sub(1)))
    } else {
        heads.iter().position(chosen).map_or(0, |k| k.saturating_sub(1))
    };
    if let Some((h, _)) = heads.get(to) {
        app.score.selected = vec![h.note];
        hear(app);
    }
}

/// Sounds the first selected note.
fn hear(app: &mut SoundApp) {
    let Some(first) = app.score.selected.first().copied() else { return };
    let s = app.engine.session();
    let found = note(s, first).and_then(|n| Some((s.find_clip(first.clip)?.0, n)));
    if let Some((track, n)) = found {
        crate::midi_editor::audition::tap(app, track, n.pitch, n.velocity);
    }
}

/// Writes the letter, as near the last note as it can be.
fn letter(app: &mut SoundApp, letter: u8) {
    let ed = &app.score;
    let start = || {
        let p = ed.shown.score.parts.first()?;
        Some((p.track, 0, 0))
    };
    let Some((track, staff, at)) = ed.caret.or_else(start) else { return };
    let key = ed.shown.score.bars.iter().rfind(|b| b.start <= at).map(|b| b.key).unwrap_or_default();
    let alter = i64::from(ed.sign.unwrap_or_else(|| key.alters(letter)));
    let last = i64::from(ed.last_pitch);
    let near = (-1..10).map(|octave| natural(letter, octave) + alter).min_by_key(|p| (p - last).abs());
    if let Some(pitch) = near {
        put(app, track, staff, at, pitch.clamp(0, 127) as u8);
    }
}
