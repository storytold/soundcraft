//! What goes along with an edit once it is made: the copies of a MIDI clip (Options › Mirrored MIDI Editing) and the
//! markers (Options › Markers Follow Edit). Both compare the session with what it was, whatever command changed it.

use soundcraft_model::{Clip, ClipContent, EditMode, Session, TrackId};
use soundcraft_time::Samples;
use std::collections::HashMap;
use std::sync::Arc;

/// Brings `now` in line after an edit of `before`, in the same undo step.
pub(crate) fn along(before: &Session, now: &mut Arc<Session>) {
    if now.edit.mirrored_midi {
        mirror(before, now);
    }
    if now.edit.markers_follow_edit && before.markers == now.markers {
        markers(before, now);
    }
}

/// A clip that had the same notes as one that was edited gets them as they are now. A clip that changed itself stays.
fn mirror(before: &Session, now: &mut Arc<Session>) {
    let clips = |s: &Session| -> Vec<Clip> {
        let all = s.tracks.iter().flat_map(|t| &t.playlists).flat_map(|p| &p.clips);
        all.filter(|c| matches!(c.content, ClipContent::Midi { .. })).cloned().collect()
    };
    let was: HashMap<_, _> = clips(before).into_iter().map(|c| (c.id, c)).collect();
    // Only notes: a clip that was cut or trimmed is another part of the music now.
    let edited = |c: &Clip| was.get(&c.id).filter(|w| w.content != c.content && w.length == c.length && w.start == c.start);
    let changes: Vec<(ClipContent, ClipContent)> = clips(now).iter().filter_map(|c| Some((edited(c)?.content.clone(), c.content.clone()))).collect();
    if changes.is_empty() {
        return;
    }
    let same = |c: &Clip| {
        let old = was.get(&c.id).filter(|w| w.content == c.content)?;
        changes.iter().find(|(from, _)| *from == old.content && !is_empty(from)).map(|(_, to)| to.clone())
    };
    let any = now.tracks.iter().flat_map(|t| &t.playlists).flat_map(|p| &p.clips).any(|c| same(c).is_some());
    if any {
        for c in Arc::make_mut(now).tracks.iter_mut().flat_map(|t| &mut t.playlists).flat_map(|p| &mut p.clips) {
            if let Some(to) = same(c) {
                c.content = to;
            }
        }
    }
}

/// Clips without notes are no copies of each other.
fn is_empty(content: &ClipContent) -> bool {
    matches!(content, ClipContent::Midi { sequence } if sequence.notes.is_empty())
}

/// The clips of `track` that are elsewhere in time than they were, as they were, and by how much.
fn moved(before: &Session, now: &Session, track: TrackId) -> Vec<(Clip, Samples)> {
    let (Some(was), Some(is)) = (before.track(track), now.track(track)) else { return Vec::new() };
    let starts: HashMap<_, _> = is.clips().iter().map(|c| (c.id, c.start)).collect();
    was.clips().iter().filter_map(|c| Some((c.clone(), starts.get(&c.id)?.saturating_sub(c.start)))).filter(|(_, by)| *by != 0).collect()
}

/// A track's own markers go with the clip they are over. Those of the rulers go with what Shuffle closes up or pushes on.
fn markers(before: &Session, now: &mut Arc<Session>) {
    let tracks: Vec<TrackId> = before.tracks.iter().map(|t| t.id).collect();
    let mut shifts: Vec<(usize, Samples)> = Vec::new();
    for track in &tracks {
        let clips = moved(before, now, *track);
        for (i, m) in before.markers.iter().enumerate().filter(|(_, m)| m.track == Some(*track)) {
            if let Some((_, by)) = clips.iter().find(|(c, _)| m.start >= c.start && m.start < c.end()) {
                shifts.push((i, *by));
            }
        }
    }
    if now.edit.edit_mode == EditMode::Shuffle {
        // The track that rippled first: with several, they moved together.
        let ripple = tracks.iter().map(|t| moved(before, now, *t)).find(|m| !m.is_empty());
        let first = ripple.and_then(|m| m.into_iter().min_by_key(|(c, _)| c.start));
        if let Some((clip, by)) = first {
            for (i, m) in before.markers.iter().enumerate().filter(|(_, m)| m.track.is_none()) {
                if m.start >= clip.start {
                    shifts.push((i, by));
                } else if by < 0 && m.start > clip.start.saturating_add(by) {
                    // Over what was cut out: to where it closed up.
                    shifts.push((i, clip.start.saturating_add(by).saturating_sub(m.start)));
                }
            }
        }
    }
    if shifts.is_empty() {
        return;
    }
    let s = Arc::make_mut(now);
    for (i, by) in shifts {
        if let Some(m) = s.markers.get_mut(i) {
            let by = by.max(-m.start);
            (m.start, m.end) = (m.start.saturating_add(by), m.end.saturating_add(by));
        }
    }
    s.markers.sort_by_key(|m| m.start);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::Engine;
    use serde_json::{Value, json};
    use soundcraft_model::{ChannelFormat, Clip, ClipContent, TrackKind};

    fn run(e: &mut Engine, id: &str, p: Value) -> Value {
        e.execute(id, &p).unwrap_or_else(|why| panic!("{id}: {why}"))
    }

    #[test]
    fn the_copies_of_a_midi_clip_take_its_new_notes_with_the_option_on() {
        for on in [false, true] {
            let mut e = Engine::default();
            let s = e.session_mut();
            let track = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
            let clip = s.new_clip_id();
            s.track_mut(track).unwrap().playlists[0].clips.push(Clip::midi(clip, "Riff", 0, 48_000, Default::default()));
            let clip = clip.0;
            let note = |pitch: u8, at: u64| json!({"clip": clip, "pitch": pitch, "start_ticks": at, "length_ticks": 480});
            run(&mut e, "midi.note_add", note(60, 0));
            run(&mut e, "edit.select", json!({"clips": [clip]}));
            run(&mut e, "edit.duplicate", json!({}));
            run(&mut e, "options.mirrored_midi", json!({"value": on}));
            run(&mut e, "midi.note_add", note(64, 480));
            let notes = |e: &Engine| -> Vec<usize> {
                let clips = e.session().tracks[0].clips();
                clips.iter().map(|c| if let ClipContent::Midi { sequence } = &c.content { sequence.notes.len() } else { 0 }).collect()
            };
            assert_eq!(notes(&e), if on { [2, 2] } else { [2, 1] });
            run(&mut e, "edit.undo", json!({}));
            assert_eq!(notes(&e), [1, 1], "one step");
        }
    }

    #[test]
    fn markers_go_with_their_clip_and_with_what_shuffle_closes_up() {
        for on in [false, true] {
            let mut e = crate::demo::demo_engine();
            e.session_mut().markers.clear();
            let kick = e.session().track_by_name("Kick").unwrap().clone();
            let first = kick.clips()[0].clone();
            run(&mut e, "options.markers_follow_edit", json!({"value": on}));
            run(&mut e, "markers.add", json!({"at": first.start + 10, "name": "In", "track": kick.id.0}));
            run(&mut e, "edit.mode", json!({"mode": "slip"}));
            run(&mut e, "edit.move_clips", json!({"clips": [first.id.0], "by": 5_000}));
            let at = |e: &Engine, name: &str| e.session().markers.iter().find(|m| m.name == name).unwrap().start;
            assert_eq!(at(&e, "In"), first.start + 10 + if on { 5_000 } else { 0 });
            run(&mut e, "edit.undo", json!({}));

            run(&mut e, "edit.separate", json!({"at": first.start + 1_000}));
            run(&mut e, "edit.separate", json!({"at": first.start + 3_000}));
            run(&mut e, "markers.add", json!({"at": first.start + 4_000, "name": "Later"}));
            run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
            run(&mut e, "edit.select", json!({"tracks": [kick.id.0], "start": first.start + 1_000, "end": first.start + 3_000}));
            run(&mut e, "edit.clear", json!({}));
            assert_eq!(at(&e, "Later"), first.start + if on { 2_000 } else { 4_000 });
        }
    }
}
