//! Patterns: the MIDI clips on a track as the MIDI Editor's pattern menu and song map list them
//! (#2394). A pattern is an ordinary clip on the track's active playlist, so a duplicate is
//! independent of its original from the start.
use super::{CommandSpec, always, bad, clip_id, edit, str_param, track_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::Sequence;
use soundcraft_model::{Clip, ClipContent, ClipId, Session, TrackId};
use soundcraft_time::{GridValue, MAX_POSITION, NoteValue, Range, Samples};
use std::collections::HashSet;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "midi.patterns", "List Patterns", [], None, "{track? | clip?} (default: the track of the clip the MIDI Editor edits)", always, list),
        cmd!(noundo "midi.pattern_select", "Edit Pattern", [], None, "{clip}", always, |e, p| {
            let id = clip_id(p, "midi.pattern_select")?;
            choose(e, "midi.pattern_select", id)
        }),
        cmd!(noundo "midi.pattern_previous", "Previous Pattern", [], Some("Alt+Up"), "{clip?} (default: the clip the MIDI Editor edits); `moved` is false on the first pattern", always, |e, p| step(e, p, false)),
        cmd!(noundo "midi.pattern_next", "Next Pattern", [], Some("Alt+Down"), "{clip?} (default: the clip the MIDI Editor edits); `moved` is false on the last pattern", always, |e, p| step(e, p, true)),
        cmd!(
            "midi.pattern_new",
            "New Pattern",
            [],
            None,
            "{clip?, name?}: an empty pattern as many bars long as `clip` (default: the clip the MIDI Editor edits), in the first free space after it",
            always,
            |e, p| add(e, p, false)
        ),
        cmd!(
            "midi.pattern_duplicate",
            "Duplicate Pattern",
            [],
            None,
            "{clip?, name?}: an independent copy of `clip` (default: the clip the MIDI Editor edits), in the first free space after it; `replaced_automation` is true when Automation Follows Edit put the copy's automation in place of some that was there",
            always,
            |e, p| add(e, p, true)
        ),
    ]
}

/// A MIDI clip of a track, with the bars it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub clip: ClipId,
    pub name: String,
    pub range: Range,
    pub first_bar: i64,
    /// The last bar it reaches into; a pattern that ends on a bar line stops at the bar before it.
    pub last_bar: i64,
}

impl Pattern {
    fn of(s: &Session, c: &Clip) -> Pattern {
        let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
        let (start, end) = (tick(c.start), tick(c.end()));
        let bar = |t| s.tempo.bar_beat_at_tick(t).bar;
        Pattern { clip: c.id, name: c.name.clone(), range: c.range(), first_bar: bar(start), last_bar: bar(end.saturating_sub(1).max(start)) }
    }

    fn json(&self) -> Value {
        json!({"clip": self.clip, "name": self.name, "start": self.range.start, "end": self.range.end, "bars": {"first": self.first_bar, "last": self.last_bar}})
    }
}

/// The MIDI clips of `track`'s active playlist, in timeline order.
pub fn patterns(s: &Session, track: TrackId) -> Vec<Pattern> {
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    let mut out: Vec<Pattern> = clips.iter().filter(|c| is_midi(c)).map(|c| Pattern::of(s, c)).collect();
    out.sort_by_key(|p| (p.range.start, p.clip.0));
    out
}

fn is_midi(c: &Clip) -> bool {
    matches!(c.content, ClipContent::Midi { .. })
}

/// The MIDI clip the MIDI Editor edits: the first selected MIDI clip, else, while it does not
/// follow the track selection (`midi.follow_track`), the clip it was on, else a MIDI clip under the
/// insertion point on a selected track, else the first clip of a selected MIDI track.
pub fn edited_midi_clip(s: &Session) -> Option<ClipId> {
    open_midi_clip(s, None)
}

/// [`edited_midi_clip`] in an editor that has `open` open: of several clips on the selected tracks that
/// the selection reaches, `open` stays.
pub fn open_midi_clip(s: &Session, open: Option<ClipId>) -> Option<ClipId> {
    let held = || super::midi_options::held_clip(s).filter(|id| s.find_clip(*id).is_some_and(|(_, c)| is_midi(c)));
    picked_clip(s).or_else(held).or_else(|| clip_of_selected_track(s, open))
}

/// The MIDI clip the other MIDI windows show, which always follow the track selection: the first
/// selected MIDI clip, else one on a selected track as for [`open_midi_clip`].
pub fn selected_midi_clip(s: &Session, open: Option<ClipId>) -> Option<ClipId> {
    picked_clip(s).or_else(|| clip_of_selected_track(s, open))
}

fn picked_clip(s: &Session) -> Option<ClipId> {
    s.edit.selected_clips.iter().find(|id| s.find_clip(**id).is_some_and(|(_, c)| is_midi(c))).copied()
}

fn clip_of_selected_track(s: &Session, open: Option<ClipId>) -> Option<ClipId> {
    let at = s.edit.selection.start;
    let clips = || s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id) && t.kind.is_midi()).flat_map(|t| t.clips().iter());
    let reached = || clips().filter(|c| c.range().contains(at) || c.range().overlaps(&s.edit.selection));
    reached().find(|c| Some(c.id) == open).or_else(|| reached().next()).or_else(|| clips().next()).map(|c| c.id)
}

/// The pattern a command acts on: `clip`, or the one the MIDI Editor edits.
fn source(e: &Engine, cmd: &str, p: &Value) -> Result<(TrackId, Clip)> {
    let s = e.session();
    let id = if let Some(v) = p.get("clip") {
        v.as_u64().map(ClipId).ok_or_else(|| bad(cmd, "`clip` must be a clip id (a number)"))?
    } else {
        edited_midi_clip(s).ok_or_else(|| bad(cmd, "no pattern to start from: select a MIDI clip, or pass `clip`"))?
    };
    let (track, clip) = s.find_clip(id).ok_or_else(|| bad(cmd, "no such clip"))?;
    if is_midi(clip) { Ok((track, clip.clone())) } else { Err(bad(cmd, "not a MIDI clip")) }
}

fn list(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.patterns";
    let track = match track_param(e, CMD, p, "track")? {
        Some(t) => t,
        None => source(e, CMD, p)?.0,
    };
    let s = e.session();
    let all = patterns(s, track);
    let current = edited_midi_clip(s).filter(|id| all.iter().any(|x| x.clip == *id));
    Ok(json!({"track": track, "current": current, "patterns": all.iter().map(Pattern::json).collect::<Vec<_>>()}))
}

/// Make `id` the clip the MIDI Editor edits, as clicking it on the timeline does.
fn choose(e: &mut Engine, cmd: &str, id: ClipId) -> Result<Value> {
    let (_, clip) = source(e, cmd, &json!({"clip": id}))?;
    let pattern = Pattern::of(e.session(), &clip);
    edit::select(e, &json!({"clips": [id]}))?;
    let mut reply = pattern.json();
    reply["moved"] = Value::Bool(true);
    Ok(reply)
}

fn step(e: &mut Engine, p: &Value, forward: bool) -> Result<Value> {
    let cmd = if forward { "midi.pattern_next" } else { "midi.pattern_previous" };
    let (track, clip) = source(e, cmd, p)?;
    let all = patterns(e.session(), track);
    let at = all.iter().position(|x| x.clip == clip.id).unwrap_or(0);
    let to = if forward { Some(at + 1) } else { at.checked_sub(1) };
    if let Some(next) = to.and_then(|i| all.get(i)) {
        return choose(e, cmd, next.clip);
    }
    let mut reply = Pattern::of(e.session(), &clip).json();
    reply["moved"] = Value::Bool(false);
    Ok(reply)
}

/// The first space after `clip` on its track that holds a pattern of the same musical length and
/// touches no other clip. Right after `clip` when that is free; a later place starts on a bar line
/// if `clip` does, so a new pattern isn't out of step because the clip before it ends mid-bar.
fn free_space(s: &Session, track: TrackId, clip: &Clip) -> Option<Range> {
    let bar = GridValue::Note { value: NoteValue::Bar, dotted: false, triplet: false };
    let line = |at| bar.line_at_or_before(at, s.sample_rate, &s.tempo, s.frame_rate);
    let on_bar = line(clip.start) == clip.start;
    let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
    // In ticks, so the pattern keeps its bars where the tempo differs.
    let length = tick(clip.end()).saturating_sub(tick(clip.start)).max(1);
    let place = |start: Samples| {
        let end = s.tempo.tick_to_samples(tick(start).saturating_add(length), s.sample_rate);
        Range { start, end: end.max(start.saturating_add(1)) }
    };
    let mut at = place(clip.end());
    let mut others: Vec<Range> = s.track(track)?.clips().iter().map(Clip::range).collect();
    others.sort_by_key(|r| r.start);
    for other in others {
        if other.overlaps(&at) {
            let start = if on_bar && line(other.end) != other.end {
                bar.next_line(line(other.end), s.sample_rate, &s.tempo, s.frame_rate).max(other.end)
            } else {
                other.end
            };
            at = place(start);
        }
    }
    (at.end <= MAX_POSITION).then_some(at)
}

/// `base` if no pattern of `all` has the name, else `base 2`, `base 3` and so on. A number `base`
/// already ends in is counted on from, so a duplicate of "Verse 2" is "Verse 3".
fn free_name(all: &[Pattern], base: &str) -> String {
    let taken: HashSet<&str> = all.iter().map(|p| p.name.as_str()).collect();
    if !taken.contains(base) {
        return base.to_string();
    }
    let numbered = base.rsplit_once(' ').filter(|(stem, _)| !stem.is_empty()).and_then(|(stem, n)| Some((stem, u64::from(n.parse::<u32>().ok()?))));
    let (stem, last) = numbered.unwrap_or((base, 1));
    // One more number than there are patterns, so one of them is free.
    (last + 1..)
        .take(all.len().saturating_add(1))
        .map(|n| format!("{stem} {n}"))
        .find(|name| !taken.contains(name.as_str()))
        .unwrap_or_else(|| base.to_string())
}

fn add(e: &mut Engine, p: &Value, copy: bool) -> Result<Value> {
    let cmd = if copy { "midi.pattern_duplicate" } else { "midi.pattern_new" };
    let (track, from) = source(e, cmd, p)?;
    let named = match p.get("name") {
        None => None,
        Some(_) => Some(str_param(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad(cmd, "`name` must be text"))?.to_string()),
    };
    let s = e.session();
    let to = free_space(s, track, &from).ok_or_else(|| bad(cmd, "no free space for another pattern on this track"))?;
    let all = patterns(s, track);
    let name = named.unwrap_or_else(|| {
        let base = if copy { from.name.clone() } else { s.track(track).map(|t| t.name.clone()).unwrap_or_default() };
        free_name(&all, &base)
    });
    let s = e.session_mut();
    let id = s.new_clip_id();
    let mut replaced = false;
    if copy {
        let mut clip = from.clone();
        // On its own from here: no loop or clip group ties it to the original, and a lock on the
        // original doesn't keep the copy from being edited.
        (clip.group, clip.loop_id, clip.edit_locked, clip.time_locked) = (None, None, false, false);
        (clip.id, clip.name, clip.start) = (id, name, to.start);
        if to.len() < clip.length {
            clip.trim_end_to(to.end);
        } else {
            clip.length = to.len();
        }
        replaced = crate::edit::place_copy(s, track, from.range(), clip);
    } else {
        crate::edit::place_clip(s, track, Clip::midi(id, name, to.start, to.len(), Sequence::default()));
    }
    let mut reply = choose(e, cmd, id)?;
    if copy {
        reply["replaced_automation"] = Value::Bool(replaced);
    }
    Ok(reply)
}
