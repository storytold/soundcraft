//! The Spot dialog: exact positions for clips in Spot mode.

use crate::controls::EditorUi as _;
use crate::theme::mono;
use craft_ui::contract::{Politeness, announce};
use egui::{Id, RichText, TextEdit, Ui, vec2};
use serde_json::{Value, json};
use soundcraft_engine::cmd::{
    MAX_POSITION,
    folder_block::{Block, clips_in},
};
use soundcraft_engine::edit::{
    Moving, TimeCtx, delta_for_end_at, delta_for_last_end_at, destinations, first_movable, landing, lands, limited_move, locked,
};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, SourceId, TrackId};
use soundcraft_time::{Range, Samples, TimeFormat, format_length};

#[derive(Debug, Clone)]
pub enum Target {
    /// Clips moving together, or copied with `copy`; the fields follow the earliest. A drag places the clip `anchor`,
    /// the one it took, and the others keep their distance from it. A MIDI clip fits the tempo where it lands, so an End
    /// typed in sets the Start that makes the clip end there at its length by then. `first` is the earliest movable clip
    /// as [`Spot::refresh`] last read it: the preview looks only it up, instead of searching every clip each redraw.
    Clips { clips: Vec<ClipId>, first: ClipId, track: Option<TrackId>, copy: bool, anchor: Option<ClipId> },
    /// The edge of a clip the Trim tool took.
    Trim { clip: ClipId, start: bool },
    /// A block on a closed folder's lane, moving as one, or copied with `copy`. OK is refused if its clips are others,
    /// somewhere else or locked by then.
    MoveBlock { folder: TrackId, block: Block, clips: Vec<Value>, copy: bool },
    /// The edge of a block on a closed folder's lane. OK is refused if other clips, or the same ones on other tracks
    /// or somewhere else, are there by then.
    TrimBlock { folder: TrackId, block: Block, clips: Vec<Value>, start: bool },
    /// An audio file dropped from the Clip List.
    Source { source: SourceId, track: TrackId },
}

#[derive(Debug, Clone)]
pub struct Spot {
    pub target: Target,
    pub start: Samples,
    pub len: Samples,
    sync: Samples,
    stamp: Option<Samples>,
    format: TimeFormat,
    text: [String; 3],
    fresh: bool,
    /// The session revision [`Spot::refresh`] last read.
    seen: Option<u64>,
    /// Start, Sync Point, End and Duration as [`fields`] last showed them, and the time scale they were in.
    shown: Option<(TimeFormat, [String; 4])>,
}

const FIELDS: [&str; 3] = ["Start", "Sync Point", "End"];

impl Spot {
    fn new(s: &Session, target: Target, start: Samples, len: Samples, sync: Samples, stamp: Option<Samples>) -> Spot {
        Spot { target, start, len, sync, stamp, format: s.edit.main_counter, text: Default::default(), fresh: true, seen: None, shown: None }
    }

    /// Clicked or dragged clips, moved `delta` so far.
    pub fn clips(s: &Session, clips: Vec<ClipId>, track: Option<TrackId>, delta: Samples) -> Option<Spot> {
        let c = first_movable(s, &clips)?;
        let stamp = stamp_of(s, c);
        Some(Spot::new(
            s,
            Target::Clips { clips, first: c.id, track, copy: false, anchor: None },
            c.start.saturating_add(delta),
            c.length,
            inside_sync(c),
            stamp,
        ))
    }

    /// Once the session is at another `revision`, takes the earliest movable clip again, with its length, Sync Point and
    /// time stamp: a script can move, trim, lock or delete clips while the dialog is open. Start stays as asked for.
    /// A caller of [`fields`] passes the engine's session and revision here before each call.
    pub fn refresh(&mut self, s: &Session, revision: u64) {
        if self.seen.replace(revision) == Some(revision) {
            return;
        }
        if let Target::Clips { clips, first, .. } = &mut self.target
            && let Some(c) = first_movable(s, clips)
        {
            *first = c.id;
            (self.len, self.sync, self.stamp) = (c.length, inside_sync(c), stamp_of(s, c));
        }
    }

    /// Whether OK copies the clips instead of moving them.
    pub fn copies(&self) -> bool {
        matches!(self.target, Target::Clips { copy: true, .. } | Target::MoveBlock { copy: true, .. })
    }

    /// The same clips, copied instead of moved when `copy` (an Alt/Option drag).
    pub fn copying(mut self, copy: bool) -> Spot {
        if let Target::Clips { copy: c, .. } = &mut self.target {
            *c = copy;
        }
        self
    }

    /// The same clips, placed by the clip `anchor` instead of the earliest.
    pub fn around(mut self, anchor: Option<ClipId>) -> Spot {
        if let Target::Clips { anchor: a, .. } = &mut self.target {
            *a = anchor;
        }
        self
    }

    /// A clip's start or end edge, dragged to `to`.
    pub fn trim(s: &Session, clip: ClipId, start: bool, to: Samples) -> Option<Spot> {
        let (_, c) = s.find_clip(clip)?;
        let (a, b) = if start { (to.min(c.end().saturating_sub(1)), c.end()) } else { (c.start, to.max(c.start.saturating_add(1))) };
        Some(Spot::new(s, Target::Trim { clip, start }, a, b.saturating_sub(a), 0, None))
    }

    /// A folder block moved, or copied, by `by`: the fields follow the whole block.
    pub fn move_block(folder: TrackId, block: Block, by: Samples, copy: bool, s: &Session) -> Spot {
        let (r, stamp) = (block.range, first_movable(s, &block.clips).and_then(|c| stamp_of(s, c)));
        let clips = placed(s, &block);
        Spot::new(s, Target::MoveBlock { folder, block, clips, copy }, r.start.saturating_add(by), r.end.saturating_sub(r.start), 0, stamp)
    }

    /// A folder block's start or end edge, dragged to `to`.
    pub fn trim_block(folder: TrackId, block: Block, start: bool, to: Samples, s: &Session) -> Spot {
        let r = block.range;
        let (a, b) = if start { (to.min(r.end.saturating_sub(1)), r.end) } else { (r.start, to.max(r.start.saturating_add(1))) };
        let clips = placed(s, &block);
        Spot::new(s, Target::TrimBlock { folder, block, clips, start }, a, b.saturating_sub(a), 0, None)
    }

    /// An audio file from the Clip List, dropped at `at`.
    pub fn source(s: &Session, source: SourceId, track: TrackId, at: Samples) -> Option<Spot> {
        let src = s.source(source)?;
        let len = i64::try_from(src.frames).unwrap_or(0);
        Some(Spot::new(s, Target::Source { source, track }, at, len, 0, Some(recorded_at(s, src.time_reference))))
    }

    /// The range the move command will give the displayed MIDI clip, or the whole folder block.
    /// Start and Sync Point still describe the requested position; the preview does not change the command.
    fn move_preview(&self, s: &Session) -> Option<Range> {
        let time = TimeCtx::of(s);
        match &self.target {
            Target::Clips { clips, first, track, anchor, .. } => {
                let (from, first) = s.find_clip(*first).filter(|(_, c)| !locked(c))?;
                if !matches!(first.content, ClipContent::Midi { .. }) {
                    return None;
                }
                let dest = move_destinations(s, clips, *track);
                let (origin, by) = limited_move(s, clips, self.start.saturating_sub(first.start), &dest, *anchor);
                Some(landing(time, moving(s, lands(&dest, from), first), origin, by))
            }
            Target::MoveBlock { block, .. } => {
                let clips = clips_in(s, block);
                if !clips.iter().any(|(_, c)| matches!(c.content, ClipContent::Midi { .. })) {
                    return None;
                }
                let delta = self.start.saturating_sub(block.range.start).max(block.range.start.saturating_neg());
                let (origin, by) = limited_move(s, &block.clips, delta, &[], None);
                clips
                    .into_iter()
                    .map(|(track, c)| landing(time, moving(s, track, c), origin, by))
                    .reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end)))
            }
            _ => None,
        }
    }

    fn duration_at(&self, s: &Session) -> (Samples, Samples) {
        self.move_preview(s).map_or((self.start, self.len), |r| (r.start, r.len()))
    }

    fn value(&self, s: &Session, field: usize) -> Samples {
        match field {
            0 => self.start,
            1 => self.start.saturating_add(self.sync),
            _ => self.move_preview(s).map_or_else(|| self.start.saturating_add(self.len), |r| r.end),
        }
    }

    /// Where the earliest clip has to start for the clips to land with it ending at `end`, or a folder block as a whole: a
    /// MIDI clip fits the tempo where it lands, so that is not `end` less the length it has now. None for other targets, or
    /// when no clip can move.
    fn start_for_end(&self, s: &Session, end: Samples) -> Option<Samples> {
        if let Target::MoveBlock { block, .. } = &self.target {
            return Some(block.range.start.saturating_add(delta_for_last_end_at(s, &block.clips, end)?));
        }
        let Target::Clips { clips, track, anchor, .. } = &self.target else { return None };
        let dest = move_destinations(s, clips, *track);
        let by = delta_for_end_at(s, clips, &dest, *anchor, end)?;
        Some(first_movable(s, clips)?.start.saturating_add(by))
    }

    pub(crate) fn set(&mut self, s: &Session, field: usize, v: Samples) {
        if field == 2
            && let Some(start) = self.start_for_end(s, v)
        {
            // The length there is what the End leaves from the Start.
            self.start = start;
            self.len = v.saturating_sub(start);
            return;
        }
        match (&self.target, field) {
            (Target::Trim { start: true, .. } | Target::TrimBlock { start: true, .. }, _) => {
                self.len = self.start.saturating_add(self.len).saturating_sub(v);
                self.start = v;
            }
            (Target::Trim { .. } | Target::TrimBlock { .. }, _) => self.len = v.saturating_sub(self.start),
            (_, 0) => self.start = v,
            (_, 1) => self.start = v.saturating_sub(self.sync),
            _ => self.start = v.saturating_sub(self.len),
        }
    }

    /// Whether the dialog has a row for this field: only clips and audio from the Clip List have a Sync Point to set.
    fn has_field(&self, field: usize) -> bool {
        field != 1 || !matches!(self.target, Target::Trim { .. } | Target::TrimBlock { .. } | Target::MoveBlock { .. })
    }

    fn editable(&self, field: usize) -> bool {
        match self.target {
            Target::Trim { start, .. } | Target::TrimBlock { start, .. } => field == if start { 0 } else { 2 },
            _ => true,
        }
    }

    /// The command OK runs; None when nothing would change.
    pub fn command(&self, s: &Session) -> Option<(String, Value)> {
        Some(match &self.target {
            Target::Clips { clips, track, copy, anchor, .. } => {
                let first = first_movable(s, clips)?.start;
                let by = self.start.saturating_sub(first);
                if by == 0 && track.is_none() {
                    return None;
                }
                let mut p = json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>(), "by": by});
                if let Some(t) = track {
                    p["track"] = json!(t.0);
                }
                if let Some(c) = anchor {
                    p["anchor"] = json!(c.0);
                }
                if *copy {
                    p["copy"] = json!(true);
                }
                ("edit.move_clips".into(), p)
            }
            Target::MoveBlock { folder, block, clips, copy } => {
                let by = self.start.saturating_sub(block.range.start);
                if by == 0 {
                    return None;
                }
                ("edit.move_block".into(), json!({"track": folder.0, "at": block.range.start, "clips": clips, "by": by, "copy": copy}))
            }
            Target::Trim { clip, start: true } => ("edit.trim_clip".into(), json!({"clip": clip.0, "start": self.start})),
            Target::Trim { clip, .. } => ("edit.trim_clip".into(), json!({"clip": clip.0, "end": self.value(s, 2)})),
            Target::TrimBlock { folder, block, clips, start } => {
                let (key, to) = if *start { ("start", self.start) } else { ("end", self.value(s, 2)) };
                ("edit.trim_block".into(), json!({"track": folder.0, "at": block.range.start, "clips": clips, key: to}))
            }
            Target::Source { source, track } => ("clip.place_source".into(), json!({"source": source.0, "track": track.0, "at": self.start})),
        })
    }
}

/// Where the tracks of the clips go, as `edit.move_clips` works it out from the first clip it finds.
fn move_destinations(s: &Session, clips: &[ClipId], track: Option<TrackId>) -> Vec<(TrackId, TrackId)> {
    track.zip(clips.iter().find_map(|c| s.find_clip(*c))).and_then(|(to, (from, _))| destinations(s, clips, from, to)).unwrap_or_default()
}

fn moving(s: &Session, track: TrackId, c: &Clip) -> Moving {
    Moving { range: c.range(), midi: matches!(c.content, ClipContent::Midi { .. }), on_bars: s.track(track).is_some_and(|t| t.ticks_timebase) }
}

/// The sync point of `c`, or 0 when it lies past the clip's end: it doesn't count then. One at the end does, as Identify
/// Sync Point allows it.
fn inside_sync(c: &Clip) -> Samples {
    if (0..=c.length).contains(&c.sync_point) { c.sync_point } else { 0 }
}

/// Where `c` was recorded, by its file's time stamp.
fn stamp_of(s: &Session, c: &Clip) -> Option<Samples> {
    let src = c.source().and_then(|id| s.source(id))?;
    Some(recorded_at(s, src.time_reference).saturating_add(c.source_offset()))
}

/// The clips of `block` as they are now, each as `[id, track, start, end]`: OK is refused when any of them is on another
/// track or somewhere else by then.
fn placed(s: &Session, block: &Block) -> Vec<Value> {
    clips_in(s, block).iter().map(|(t, c)| json!([c.id, t.0, c.start, c.end()])).collect()
}

/// Timeline position of a BWF time stamp (samples since midnight).
pub(crate) fn recorded_at(s: &Session, time_reference: u64) -> Samples {
    i64::try_from(time_reference).unwrap_or(0).saturating_sub(s.timecode_start)
}

fn field_id(field: usize) -> Id {
    Id::unique(("spot_field", field))
}

/// Tells screen readers the values that changed away from the keyboard focus: they follow what is typed in another field,
/// the Use button and other edits of the session. A new time scale only rewrites them, so it says nothing.
fn announce_changes(ui: &Ui, s: &Session, d: &mut Spot, duration: String) {
    let [start, sync, end] = [0, 1, 2].map(|i| s.format_position(d.value(s, i), d.format));
    let now = [start, sync, end, duration];
    let focused = |i: usize| ui.memory(|m| m.has_focus(field_id(i)));
    let previous = d.shown.take();
    let mut shown = now.clone();
    if let Some((format, before)) = &previous
        && *format == d.format
    {
        // A field with the focus keeps the text it had, so a value that changed behind it is not what the screen shows yet:
        // it stays as it was until the focus leaves and the text is rewritten, and that change is announced then.
        for (i, shown) in shown.iter_mut().enumerate().take(FIELDS.len()) {
            if focused(i) && d.has_field(i) && s.parse_position(&d.text[i], d.format).ok() != Some(d.value(s, i)) {
                shown.clone_from(&before[i]);
            }
        }
    }
    d.shown = Some((d.format, shown));
    let Some((format, before)) = previous else { return };
    if format != d.format {
        return;
    }
    let changed: Vec<String> = FIELDS
        .into_iter()
        .chain(["Duration"])
        .zip(now.iter().zip(&before))
        .enumerate()
        .filter(|(i, (_, (now, before)))| now != before && d.has_field(*i) && !focused(*i))
        .map(|(_, (label, (now, _)))| format!("{}: {now}", crate::localization::text(label)))
        .collect();
    if !changed.is_empty() {
        announce(ui.ctx(), changed.join(", "), Politeness::Polite);
    }
}

/// One editable Spot field: accept the entered position when it parses and lies in `-MAX_POSITION..=MAX_POSITION`,
/// or show the formatted value when read-only.
fn spot_field_row(ui: &mut Ui, s: &Session, d: &mut Spot, i: usize, label: &str) {
    let show = |at: Samples, f: TimeFormat| s.format_position(at, f);
    let lab = ui.caption(label);
    if d.editable(i) {
        let id = field_id(i);
        if !ui.memory(|m| m.has_focus(id)) {
            d.text[i] = show(d.value(s, i), d.format);
        }
        let r = ui.add(TextEdit::singleline(&mut d.text[i]).id(id).font(mono(13.0)).desired_width(150.0)).labelled_by(lab.id);
        if r.changed()
            && let Ok(v) = s.parse_position(&d.text[i], d.format)
            && (-MAX_POSITION..=MAX_POSITION).contains(&v)
        {
            d.set(s, i, v);
        }
        if std::mem::take(&mut d.fresh) {
            r.request_focus();
            select_all(ui, id, &d.text[i]);
        }
    } else {
        ui.add(crate::controls::report_text(RichText::new(show(d.value(s, i), d.format)).font(mono(13.0))));
    }
    ui.end_row();
}

fn original_time_stamp_row(ui: &mut Ui, s: &Session, d: &mut Spot, at: Samples) {
    ui.caption(crate::localization::text("Original Time Stamp"));
    ui.horizontal(|ui| {
        ui.add(crate::controls::report_text(RichText::new(s.format_position(at, TimeFormat::Timecode)).font(mono(13.0))));
        if ui.action(crate::localization::text("Use")).on_hover_text(crate::localization::text("Spot to where it was recorded")).clicked() {
            d.start = at;
        }
    });
    ui.end_row();
}

/// The dialog's fields; the caller adds OK and Cancel, and calls [`Spot::refresh`] first.
pub fn fields(ui: &mut Ui, s: &Session, d: &mut Spot) {
    egui::Grid::new("spot").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
        let scale = ui.caption(crate::localization::text("Time Scale"));
        let time_scale = crate::controls::Picker::new("spot_scale").selected_text(crate::localization::text(d.format.label())).show_ui(ui, |ui| {
            for f in TimeFormat::ALL {
                ui.choose(&mut d.format, f, crate::localization::text(f.label()));
            }
        });
        time_scale.response.labelled_by(scale.id);
        ui.end_row();
        for (i, label) in FIELDS.into_iter().enumerate() {
            if d.has_field(i) {
                spot_field_row(ui, s, d, i, label);
            }
        }
        let (start, len) = d.duration_at(s);
        ui.caption(crate::localization::text("Duration"));
        let duration = format_length(start, len, d.format, s.sample_rate, &s.tempo, s.frame_rate);
        ui.add(crate::controls::report_text(RichText::new(&duration).font(mono(13.0))));
        ui.end_row();
        announce_changes(ui, s, d, duration);
        if let Some(at) = d.stamp {
            original_time_stamp_row(ui, s, d, at);
        }
    });
}

fn select_all(ui: &Ui, id: Id, text: &str) {
    let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::default(), egui::text::CCursor::new(text.chars().count()))));
    state.store(ui.ctx(), id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_engine::Engine;

    #[test]
    fn spot_end_and_duration_follow_the_move_after_start_or_sync_is_entered() {
        let mut e = Engine::default();
        let sec = e.session().sample_rate.as_f64() as Samples;
        let slow = 8 * sec;
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 60, "at": slow})).unwrap();
        let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * sec})).unwrap()["clip"].as_u64().unwrap();
        let clip = ClipId(clip);
        let sync = sec / 4;
        e.session_mut().find_clip_mut(clip).unwrap().sync_point = sync;
        let s = e.session();
        let starting_at = |by| Spot::clips(s, vec![clip], None, by).unwrap();
        let mut by_start = starting_at(0);
        by_start.set(s, 0, slow);
        let mut by_sync = starting_at(0);
        by_sync.set(s, 1, slow + sync);
        assert_eq!(by_sync.value(s, 1), slow + sync);
        let mut after_end = starting_at(0);
        after_end.set(s, 2, 4 * sec);
        after_end.set(s, 0, slow);
        for (how, spot) in [("drag", starting_at(slow)), ("Start", by_start), ("Sync Point", by_sync), ("End then Start", after_end)] {
            let (command, params) = spot.command(s).unwrap();
            let mut dropped = Engine::new(s.clone());
            dropped.execute(&command, &params).unwrap();
            let actual = dropped.session().find_clip(clip).unwrap().1.range();
            assert_eq!(spot.value(s, 2), actual.end, "{how}: displayed End agrees with the drop");
            assert_eq!(spot.duration_at(s), (actual.start, actual.len()), "{how}: displayed Duration agrees with the drop");
            assert!(actual.len() > 2 * sec);
        }
    }

    #[test]
    fn an_open_spot_follows_the_clip_that_becomes_earliest() {
        let demo = soundcraft_engine::demo::demo_engine();
        let sec = demo.session().sample_rate.as_f64() as Samples;
        for (audio, change) in [(false, "clip.edit_lock"), (true, "clip.edit_lock"), (false, "edit.move_clips"), (true, "edit.move_clips")] {
            let mut e = Engine::new(Session::new("Spot", demo.session().sample_rate));
            e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
            e.execute("event.tempo", &json!({"bpm": 60, "at": 8 * sec})).unwrap();
            let mut midi = |at: Samples, len: Samples| {
                ClipId(e.execute("midi.new_clip", &json!({"track": "Keys", "start": at, "length": len})).unwrap()["clip"].as_u64().unwrap())
            };
            let a = midi(0, 2 * sec);
            let b = if audio {
                let s = e.session_mut();
                s.sources = demo.session().sources.clone();
                let mut take = demo.session().track_by_name("Kick").unwrap().clips()[0].clone();
                (take.id, take.start, take.length) = (s.new_clip_id(), 4 * sec, 3 * sec);
                let id = take.id;
                let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Take"));
                s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(take);
                id
            } else {
                midi(4 * sec, 3 * sec)
            };
            let mut spot = Spot::clips(e.session(), vec![a, b], None, 0).unwrap();
            spot.refresh(e.session(), e.revision);
            let params = if change == "edit.move_clips" { json!({"clips": [a.0], "by": 10 * sec}) } else { json!({"clips": [a.0]}) };
            e.execute(change, &params).unwrap();
            let s = e.session();
            spot.refresh(s, e.revision);
            spot.set(s, 0, 8 * sec);
            let (command, params) = spot.command(s).unwrap();
            let mut dropped = Engine::new(s.clone());
            dropped.execute(&command, &params).unwrap();
            let actual = dropped.session().find_clip(b).unwrap().1.range();
            assert_eq!(spot.value(s, 2), actual.end, "{change}, audio={audio}: displayed End agrees with the drop");
            assert_eq!(spot.duration_at(s), (actual.start, actual.len()), "{change}, audio={audio}: displayed Duration agrees with the drop");
        }
    }

    #[test]
    fn spot_announces_the_values_that_change_away_from_the_focused_field() {
        let mut e = Engine::default();
        let sec = e.session().sample_rate.as_f64() as Samples;
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 60, "at": 8 * sec})).unwrap();
        let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * sec})).unwrap()["clip"].as_u64().unwrap();
        let clip = ClipId(clip);
        let mut spot = Spot::clips(e.session(), vec![clip], None, 0).unwrap();
        spot.format = TimeFormat::Samples;
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, (e, spot): &mut (Engine, Spot)| {
                spot.refresh(e.session(), e.revision);
                fields(ui, e.session(), spot);
            },
            (e, spot),
        );
        let said = |ctx: &egui::Context| craft_ui::runtime::frame::take_output(ctx).announcements;
        let values = |h: &egui_kittest::Harness<'_, (Engine, Spot)>| {
            let (e, spot) = h.state();
            let show = |at| e.session().format_position(at, spot.format);
            let (start, len) = spot.duration_at(e.session());
            let s = e.session();
            let duration = format_length(start, len, spot.format, s.sample_rate, &s.tempo, s.frame_rate);
            (show(spot.value(s, 1)), show(spot.value(s, 2)), duration)
        };
        h.step();
        assert!(said(&h.ctx).is_empty(), "opening says nothing: the Start field has the focus");

        // Typed into the focused Start: the others follow, to where the tempo is slower.
        h.input_mut().events.push(egui::Event::Text((8 * sec).to_string()));
        h.step();
        let (sync, end, duration) = values(&h);
        assert_eq!(said(&h.ctx), [format!("Sync Point: {sync}, End: {end}, Duration: {duration}")]);
        h.step();
        assert!(said(&h.ctx).is_empty(), "an idle frame says nothing");

        // A script trims the clip: its End and Duration change, its Start stays as asked for.
        h.state_mut().0.execute("edit.trim_clip", &json!({"clip": clip.0, "end": sec})).unwrap();
        h.step();
        let (_, end, duration) = values(&h);
        assert_eq!(said(&h.ctx), [format!("End: {end}, Duration: {duration}")]);

        h.state_mut().1.format = TimeFormat::MinSecs;
        h.step();
        assert!(said(&h.ctx).is_empty(), "a new time scale says nothing");
    }

    #[test]
    fn spot_announces_a_focused_fields_new_text_once_the_focus_leaves() {
        let mut e = Engine::default();
        let sec = e.session().sample_rate.as_f64() as Samples;
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * sec})).unwrap()["clip"].as_u64().unwrap();
        let clip = ClipId(clip);
        let mut spot = Spot::clips(e.session(), vec![clip], None, 0).unwrap();
        spot.format = TimeFormat::Samples;
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, (e, spot): &mut (Engine, Spot)| {
                spot.refresh(e.session(), e.revision);
                fields(ui, e.session(), spot);
            },
            (e, spot),
        );
        let said = |ctx: &egui::Context| craft_ui::runtime::frame::take_output(ctx).announcements;
        h.step();
        h.ctx.memory_mut(|m| m.request_focus(field_id(2)));
        h.step();
        said(&h.ctx);

        h.state_mut().0.execute("edit.trim_clip", &json!({"clip": clip.0, "end": sec})).unwrap();
        h.step();
        let s = h.state().0.session();
        let duration = format_length(0, sec, TimeFormat::Samples, s.sample_rate, &s.tempo, s.frame_rate);
        assert_eq!(said(&h.ctx), [format!("Duration: {duration}")], "End keeps its old text while it has the focus");

        h.ctx.memory_mut(|m| m.request_focus(field_id(0)));
        h.step();
        h.step();
        assert_eq!(said(&h.ctx), [format!("End: {sec}")], "its new text is announced when the focus leaves");
    }

    #[test]
    fn a_folder_spot_preview_follows_whichever_clip_ends_last_at_the_new_tempo() {
        let demo = soundcraft_engine::demo::demo_engine();
        let mut s = Session::new("Spot block", demo.session().sample_rate);
        s.sources = demo.session().sources.clone();
        let audio = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Take"));
        let sec = s.sample_rate.as_f64() as Samples;
        let mut take = demo.session().track_by_name("Kick").unwrap().clips()[0].clone();
        (take.id, take.start, take.length) = (s.new_clip_id(), 0, 3 * sec);
        s.track_mut(audio).unwrap().playlist_mut().unwrap().clips.push(take);
        let mut e = Engine::new(s);
        let slow = 8 * sec;
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * sec})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 60, "at": slow})).unwrap();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["Take", "Keys"], "name": "Band"})).unwrap();
        e.execute("track.folder_toggle", &json!({"track": "Band", "open": false})).unwrap();
        let s = e.session();
        let folder = s.track_by_name("Band").unwrap().id;
        let block = soundcraft_engine::cmd::folder_block::block_at(s, folder, 0).unwrap();
        for copy in [false, true] {
            let mut spot = Spot::move_block(folder, block.clone(), 0, copy, s);
            spot.set(s, 0, slow);
            let (command, params) = spot.command(s).unwrap();
            let mut dropped = Engine::new(s.clone());
            dropped.execute(&command, &params).unwrap();
            let after = soundcraft_engine::cmd::folder_block::block_at(dropped.session(), folder, slow).unwrap().range;
            assert!(after.len() > block.range.len(), "MIDI becomes the longest clip in the block");
            assert_eq!(spot.value(s, 2), after.end, "copy={copy}: displayed End agrees with the drop");
            assert_eq!(spot.duration_at(s), (after.start, after.len()), "copy={copy}: displayed Duration agrees with the drop");
        }
    }
}
