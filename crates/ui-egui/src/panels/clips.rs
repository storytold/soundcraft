use super::{ClipId, Rect, Sense, SoundApp, SourceId, Tokens, Ui, bold, json, panel_header, pos2, regular, rgb, vec2, with_pending_offset};
use crate::controls::EditorUi as _;

/// One row of the clip list: a whole file, or a clip on a track (positions in the session).
#[derive(Clone, Copy)]
enum ClipRow {
    Source(usize),
    Clip { track: usize, clip: usize },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Kinds {
    files: bool,
    clips: bool,
}

impl Kinds {
    fn of(ui: &crate::UiState) -> Kinds {
        Kinds { files: ui.clip_list_files, clips: ui.clip_list_clips }
    }
}

/// The clip list's rows for one document revision and filter. A drum edit holds tens of thousands
/// of clips: the rows are listed (and filtered) when either changes, not every frame.
#[derive(Clone)]
struct ClipRows {
    revision: u64,
    filter: String,
    kinds: Kinds,
    /// The subset marker and duplicate numbers depend on the language.
    language: crate::localization::Language,
    rows: std::sync::Arc<Vec<ClipRow>>,
    labels: std::sync::Arc<std::collections::HashMap<u64, Label>>,
}

#[derive(Clone, Copy, Default)]
struct Label {
    subset: bool,
    number: Option<usize>,
}

impl Label {
    fn shown(self, name: &str) -> String {
        if self.subset {
            let name = crate::localized_format!("{name} (subset)", name = name);
            row_name(&name, self.number)
        } else {
            row_name(name, self.number)
        }
    }
}

// Session::source and Session::video scan their lists. Index lengths once per list rebuild,
// so a session with one source per clip does not take quadratic time to filter.
fn subset_labels(s: &soundcraft_model::Session) -> std::collections::HashMap<u64, Label> {
    use soundcraft_model::ClipContent;
    let rate = s.sample_rate.hz();
    let audio: std::collections::HashMap<_, _> = s.sources.iter().map(|src| (src.id, soundcraft_engine::edit::audio_frames_at(src, rate))).collect();
    let video: std::collections::HashMap<_, _> = s.videos.iter().map(|v| (v.id, s.sample_rate.samples(v.duration.clamp(0.0, 1e7)))).collect();
    let subset = |c: &soundcraft_model::Clip| match c.content {
        // As in edit::trim_source_bounds, a stretched recording occupies more timeline samples.
        ClipContent::Audio { source, offset } => {
            audio.get(&source).is_some_and(|&frames| offset > 0 || c.length < soundcraft_engine::edit::whole_audio_length(s, c, frames))
        }
        // Video plays in timeline samples regardless of audio stretch (video_track::movie_secs).
        ClipContent::Video { source, offset } => video.get(&source).is_some_and(|&length| offset > 0 || c.length < length),
        ClipContent::Midi { .. } => false,
    };
    s.tracks.iter().flat_map(|tr| tr.clips()).filter(|c| subset(c)).map(|c| (c.id.0, Label { subset: true, number: None })).collect()
}

/// Keep numbers in track order even when filtered. Reserve literal names before adding suffixes:
/// a clip already called "Kick (subset)" or "Kick (1)" must stay distinguishable.
fn clip_labels(s: &soundcraft_model::Session) -> std::collections::HashMap<u64, Label> {
    let clips = || s.tracks.iter().flat_map(|tr| tr.clips().iter());
    let mut total: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for c in clips() {
        *total.entry(c.name.as_str()).or_default() += 1;
    }
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    // Two different stored names can produce the same numbered label after marking a subset.
    let mut assigned = std::collections::HashSet::new();
    let mut labels = subset_labels(s);
    for c in clips() {
        let mut label = labels.get(&c.id.0).copied().unwrap_or_default();
        let repeated = total.get(c.name.as_str()).is_some_and(|&n| n > 1);
        if repeated || (label.subset && total.contains_key(label.shown(&c.name).as_str())) {
            let n = seen.entry(c.name.as_str()).or_default();
            loop {
                *n += 1;
                label.number = Some(*n);
                let shown = label.shown(&c.name);
                if !total.contains_key(shown.as_str()) && assigned.insert(shown) {
                    break;
                }
            }
            labels.insert(c.id.0, label);
        }
    }
    labels
}

impl ClipRows {
    /// Whether these rows still describe the session at `revision`, filtered by `filter` and `kinds`, in `language`.
    fn fresh(&self, revision: u64, filter: &str, kinds: Kinds, language: crate::localization::Language) -> bool {
        self.revision == revision && self.filter == filter && self.kinds == kinds && self.language == language
    }
}

/// The name a clip row shows: the clip's name, numbered when another clip has the same name.
fn row_name(name: &str, number: Option<usize>) -> String {
    match number {
        Some(n) => crate::localized_format!("{name} ({n})", name = name, n = n),
        None => name.to_string(),
    }
}

/// The rows of these kinds whose shown name holds `needle` (lower case): a numbered clip matches by its number too.
fn clip_rows(s: &soundcraft_model::Session, needle: &str, kinds: Kinds, labels: &std::collections::HashMap<u64, Label>) -> Vec<ClipRow> {
    let shown = |name: &str| soundcraft_engine::cmd::name_holds(name, needle);
    // Whole files first (bold), then clips on tracks.
    let sources = s
        .sources
        .iter()
        .enumerate()
        .filter(|(_, src)| kinds.files && shown(&format!("{} ({}ch)", src.name, src.channels)))
        .map(|(i, _)| ClipRow::Source(i));
    let clips = s.tracks.iter().enumerate().filter(|_| kinds.clips).flat_map(|(track, tr)| {
        tr.clips()
            .iter()
            .enumerate()
            .filter(|(_, c)| shown(&labels.get(&c.id.0).copied().unwrap_or_default().shown(&c.name)))
            .map(move |(clip, _)| ClipRow::Clip { track, clip })
    });
    sources.chain(clips).collect()
}

/// Selects the first row of the list, as it is filtered now, whose name starts with `text` (lower case letters and
/// digits; the name's other characters don't count), scrolls to it and returns its name.
pub(super) fn select_by_name(app: &mut SoundApp, ctx: &egui::Context, text: &str) -> Option<String> {
    let filter: String = ctx.data(|d| d.get_temp(egui::Id::unique("clip_filter"))).unwrap_or_default();
    let s = app.engine.session();
    let rows = clip_rows(s, &filter.to_lowercase(), Kinds::of(&app.ui), &clip_labels(s));
    let (target, name, params) = rows.iter().find_map(|row| {
        let (name, params, target) = match *row {
            ClipRow::Source(at) => s.sources.get(at).map(|x| (&x.name, json!({"sources": [x.id.0]}), ScrollTarget::Source(x.id.0)))?,
            ClipRow::Clip { track, clip } => {
                s.tracks.get(track)?.clips().get(clip).map(|c| (&c.name, json!({"clips": [c.id.0]}), ScrollTarget::Clip(c.id.0)))?
            }
        };
        name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>().starts_with(text).then(|| (target, name.clone(), params))
    })?;
    app.run("edit.select", params).ok()?;
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("clip_scroll_to"), Some(target)));
    Some(name)
}

/// The row a name key selected, kept by identity: the list may be rebuilt (a switch, the search) before it is drawn.
#[derive(Clone, Copy)]
enum ScrollTarget {
    Source(u64),
    Clip(u64),
}

/// The position of `target` among `rows`, as the list is now; `None` when its row is no longer listed.
fn row_of(s: &soundcraft_model::Session, rows: &[ClipRow], target: ScrollTarget) -> Option<usize> {
    rows.iter().position(|row| match (*row, target) {
        (ClipRow::Source(at), ScrollTarget::Source(id)) => s.sources.get(at).is_some_and(|x| x.id.0 == id),
        (ClipRow::Clip { track, clip }, ScrollTarget::Clip(id)) => {
            s.tracks.get(track).and_then(|tr| tr.clips().get(clip)).is_some_and(|c| c.id.0 == id)
        }
        _ => false,
    })
}

/// Clips panel with a filter and a revision-cached list of audio sources and clips.
pub fn clip_list(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let header = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 22.0));
    panel_header(ui, "CLIPS");
    let focus = Rect::from_center_size(pos2(header.max.x - 18.0, header.center().y), vec2(28.0, 18.0));
    super::list_focus::button(app, ui, focus, super::list_focus::List::Clips);
    let fkey = egui::Id::unique("clip_filter");
    let mut filter: String = ui.ctx().memory(|m| m.data.get_temp(fkey)).unwrap_or_default();
    let hint = crate::localization::text("🔍 Find clips");
    let field = ui.add(egui::TextEdit::singleline(&mut filter).hint_text(hint).desired_width(f32::INFINITY));
    crate::widgets::named_text_field(field, hint.strip_prefix('🔍').unwrap_or(hint).trim_start());
    ui.ctx().memory_mut(|m| m.data.insert_temp(fkey, filter.clone()));
    let needle = filter.to_lowercase();
    kind_switches(app, ui);
    let kinds = Kinds::of(&app.ui);
    #[cfg(any(unix, windows))]
    crate::media_catalog::panel(app, ui, &needle);
    let rkey = egui::Id::unique("clip_rows");
    let revision = app.engine.revision;
    let language = crate::localization::current_language();
    let cached = ui.ctx().memory(|m| m.data.get_temp::<ClipRows>(rkey)).filter(|c| c.fresh(revision, &needle, kinds, language));
    let (rows, labels) = match cached {
        Some(c) => (c.rows, c.labels),
        None => {
            let labels = std::sync::Arc::new(clip_labels(app.engine.session()));
            let rows = std::sync::Arc::new(clip_rows(app.engine.session(), &needle, kinds, &labels));
            let cache = ClipRows { revision, filter: needle, kinds, language, rows: rows.clone(), labels: labels.clone() };
            ui.ctx().memory_mut(|m| m.data.insert_temp(rkey, cache));
            (rows, labels)
        }
    };
    let session = app.engine.session();
    if rows.is_empty() && (!session.sources.is_empty() || session.tracks.iter().any(|t| !t.clips().is_empty())) {
        ui.label(crate::localization::text("Nothing to show with this search and these switches."));
    }
    let row_h = 17.0;
    let mut clips_area = with_pending_offset(egui::ScrollArea::vertical().id_salt("clips_scroll"), ui, "clips_scroll");
    if let Some(target) = ui.data_mut(|d| d.remove_temp::<Option<ScrollTarget>>(egui::Id::unique("clip_scroll_to")).flatten())
        && let Some(row) = row_of(app.engine.session(), &rows, target)
    {
        clips_area = clips_area.vertical_scroll_offset(row as f32 * (row_h + ui.spacing().item_spacing.y));
    }
    clips_area.auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, shown| {
        // Only the rows in view: what they show is read now, before any of them acts on the session.
        // (id, shown name, the clip's own name, whole file, colour, selected)
        let items: Vec<(u64, String, String, bool, [u8; 3], bool)> = {
            let s = app.engine.session();
            rows.get(shown)
                .unwrap_or_default()
                .iter()
                .filter_map(|row| match *row {
                    ClipRow::Source(i) => s.sources.get(i).map(|src| {
                        let name = format!("{} ({}ch)", src.name, src.channels);
                        (src.id.0, name.clone(), name, true, [150, 150, 150], s.edit.selected_sources.contains(&src.id))
                    }),
                    ClipRow::Clip { track, clip } => {
                        let tr = s.tracks.get(track)?;
                        let c = tr.clips().get(clip)?;
                        let name = labels.get(&c.id.0).copied().unwrap_or_default().shown(&c.name);
                        Some((c.id.0, name, c.name.clone(), false, c.color.unwrap_or(tr.color), s.edit.selected_clips.contains(&c.id)))
                    }
                })
                .collect()
        };
        for (id, name, own, whole, color, selected) in items {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), if whole { Sense::click_and_drag() } else { Sense::click() });
            // A painted row: screen readers get its shown name and whether it is selected (a list option is
            // selected, not toggled, so the state is set on the node itself).
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListBoxOption, true, &name));
            ui.ctx().accesskit_node_builder(resp.id, |node| node.set_selected(selected));
            resp.context_menu(|ui| {
                if whole {
                    if ui.action(crate::localization::text("Place on New Track")).clicked() {
                        let _ = app.run("clip.place_source", json!({"source": id}));
                        ui.close();
                    }
                    let sel_track = app.engine.session().edit.selected_tracks.first().map(|t| t.0);
                    if let Some(t) = sel_track
                        && ui.action(crate::localization::text("Place on Selected Track")).clicked()
                    {
                        let _ = app.run("clip.place_source", json!({"source": id, "track": t}));
                        ui.close();
                    }
                    ui.rule();
                }
                if !whole && ui.action(crate::localization::text("Auto Rename…")).clicked() {
                    // The selected clips when the row is one of them, otherwise the row's clip.
                    let clips = if selected { app.engine.session().edit.selected_clips.clone() } else { vec![ClipId(id)] };
                    app.dialogs.open_auto_rename(&app.engine, clips);
                    ui.close();
                }
                if !whole {
                    let one = ClipId(id);
                    crate::batch_rename::clip_menu_item(app, ui, Some(resp.id), |e| {
                        if selected { e.session().edit.selected_clips.clone() } else { vec![one] }
                    });
                }
                if ui.action(crate::localization::text("Clear…")).clicked() {
                    let (clips, sources) = if whole { (vec![], vec![SourceId(id)]) } else { (vec![ClipId(id)], vec![]) };
                    app.dialogs.open_clear(&app.engine, clips, sources);
                    ui.close();
                }
            });
            if whole {
                // Whole files drag onto tracks.
                resp.dnd_set_drag_payload(crate::DragSource(id));
                if resp.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
            }
            if selected {
                ui.painter().rect_filled(r, 0.0, t.row_selected);
            }
            ui.painter().rect_filled(Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 4.0), vec2(9.0, 9.0)), 1.0, rgb(color));
            let left = r.min.x + 22.0;
            let font = if whole { bold(11.0) } else { regular(11.0) };
            let subset = !whole && labels.get(&id).is_some_and(|label| label.subset);
            let bg = if selected { t.row_selected } else { t.panel_bg };
            let ink = if subset && crate::theme::contrast_ratio(t.text_dim, bg) >= 4.5 { t.text_dim } else { t.text };
            let ink = if selected { t.on_row(ink, 4.5) } else { ink };
            let (head, tail) = row_galleys(ui.painter(), &name, &own, font, ink, r.max.x - left - 4.0);
            let painter = ui.painter().with_clip_rect(r);
            painter.galley(pos2(left, r.center().y - head.size().y / 2.0), head.clone(), ink);
            painter.galley(pos2(left + head.size().x, r.center().y - tail.size().y / 2.0), tail, ink);
            crate::widgets::show_focus(ui.painter(), r, &resp);
            if resp.clicked() {
                let _ = app.run("edit.select", if whole { json!({"sources": [id]}) } else { json!({"clips": [id]}) });
            }
        }
        // The rows are the options of one list, named for screen readers (a widget's node hangs under its Ui's unique id).
        ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
            node.set_role(egui::accesskit::Role::ListBox);
            node.set_label(crate::localization::text("Clips"));
        });
    });
}

fn kind_switches(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    ui.horizontal(|ui| {
        let size = vec2(((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(24.0), 20.0);
        // The tip is also the button's name for screen readers, so it starts with the translated label the button shows.
        let files = crate::localization::text("Files");
        let clips = crate::localization::text("Clips");
        for (on, label, tip) in [
            (&mut app.ui.clip_list_files, files, crate::localized_format!("{label}: show whole audio files in the Clip List", label = files)),
            (&mut app.ui.clip_list_clips, clips, crate::localized_format!("{label}: show the clips on tracks in the Clip List", label = clips)),
        ] {
            let resp = crate::widgets::text_toggle(ui, size, label, *on, t.accent, &tip);
            if *on {
                // Colour must not be the only signal. The bar takes the ink the label has, which reads on the accent.
                let bar = Rect::from_center_size(resp.rect.center_bottom() - vec2(0.0, 2.5), vec2(size.x - 8.0, 2.0));
                ui.painter().rect_filled(bar, 0.0, t.text_on(crate::theme::composite(t.accent, t.panel_bg)));
            }
            if resp.clicked() {
                *on = !*on;
            }
        }
    });
}

/// `view.clip_list_files` and `view.clip_list_clips`: `value` sets the switch, without it the command flips it.
/// A `value` that is not `true` or `false` is refused and leaves the switch as it was.
pub(crate) fn switch_clip_list_kind(app: &mut SoundApp, id: &str, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    let files = id == "view.clip_list_files";
    let set = match p.get("value") {
        None => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| format!("{id}: value must be true or false, not {v}"))?),
    };
    let on = if files { &mut app.ui.clip_list_files } else { &mut app.ui.clip_list_clips };
    *on = set.unwrap_or(!*on);
    let on = *on;
    app.ui.say(
        crate::localization::text(match (files, on) {
            (true, true) => "The Clip List shows files",
            (true, false) => "The Clip List hides files",
            (false, true) => "The Clip List shows clips",
            (false, false) => "The Clip List hides clips",
        })
        .to_owned(),
    );
    Ok(json!({"value": on}))
}

/// A row's text laid out in `room` points: the clip's own name, shortened with "…" when it doesn't fit, then what the
/// shown name adds after it (the subset marker and duplicate number), which always stays whole so rows of one name never look
/// the same. A shown name that doesn't start with the clip's name (a translation that puts the number first) is
/// shortened as one piece.
fn row_galleys(
    painter: &egui::Painter,
    shown: &str,
    own: &str,
    font: egui::FontId,
    color: egui::Color32,
    room: f32,
) -> (std::sync::Arc<egui::Galley>, std::sync::Arc<egui::Galley>) {
    let (head, tail) = match shown.strip_prefix(own) {
        Some(tail) if !own.is_empty() => (own, tail),
        _ => (shown, ""),
    };
    let tail = painter.layout_no_wrap(tail.to_owned(), font.clone(), color);
    (crate::widgets::elided(painter, head, font, color, room - tail.size().x), tail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, Clip, Session, TrackKind};

    const ALL: Kinds = Kinds { files: true, clips: true };

    #[test]
    fn clip_rows_list_every_clip_in_track_order_and_filter_by_name() {
        let mut s = Session::default();
        for names in [["Kick 1", "Snare 1"], ["Kick 2", "Tom"]] {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            for (i, n) in names.into_iter().enumerate() {
                let c = Clip::audio(s.new_clip_id(), n, SourceId(1), 0, i as i64 * 100, 100);
                s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
            }
        }
        let names = |rows: Vec<ClipRow>| -> Vec<String> {
            rows.into_iter()
                .filter_map(|r| match r {
                    ClipRow::Clip { track, clip } => Some(s.tracks[track].clips()[clip].name.clone()),
                    ClipRow::Source(_) => None,
                })
                .collect()
        };
        let none = std::collections::HashMap::new();
        assert_eq!(names(clip_rows(&s, "", ALL, &none)), ["Kick 1", "Snare 1", "Kick 2", "Tom"]);
        assert_eq!(names(clip_rows(&s, "kick", ALL, &none)), ["Kick 1", "Kick 2"]);
        assert!(clip_rows(&s, "cowbell", ALL, &none).is_empty());
    }

    #[test]
    fn clips_sharing_a_name_get_distinct_numbers_in_track_order_and_unique_names_none() {
        let mut s = Session::default();
        let mut ids = Vec::new();
        for names in [["Kick", "Snare"], ["Kick", "Tom"], ["Kick", "Snare"]] {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            for (i, n) in names.into_iter().enumerate() {
                let c = Clip::audio(s.new_clip_id(), n, SourceId(1), 0, i as i64 * 100, 100);
                ids.push((n, c.id.0));
                s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
            }
        }
        let labels = clip_labels(&s);
        let shown: Vec<String> = ids.iter().map(|(n, id)| labels.get(id).copied().unwrap_or_default().shown(n)).collect();
        let distinct: std::collections::HashSet<&String> = shown.iter().collect();
        assert_eq!(distinct.len(), shown.len(), "no two rows read the same: {shown:?}");
        let tom = ids.iter().position(|(n, _)| *n == "Tom").unwrap();
        assert_eq!(shown[tom], "Tom", "a name no other clip has stays as it is");
        let kicks: Vec<usize> = ids.iter().filter(|(n, _)| *n == "Kick").map(|(_, id)| labels[id].number.unwrap()).collect();
        assert!(kicks.windows(2).all(|w| w[0] < w[1]), "numbers rise in track order: {kicks:?}");
        assert!(shown.iter().all(|row| ids.iter().any(|(n, _)| row.starts_with(n))), "each row starts with the clip's name");
    }

    /// A session of one track holding clips with these names; returns it and the clip ids in order.
    fn session_of(names: &[&str]) -> (Session, Vec<u64>) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut ids = Vec::new();
        for (i, n) in names.iter().enumerate() {
            let c = Clip::audio(s.new_clip_id(), *n, SourceId(1), 0, i as i64 * 100, 100);
            ids.push(c.id.0);
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        }
        (s, ids)
    }

    #[test]
    fn a_missing_recording_uses_its_own_rate_for_the_file_and_the_session_rate_for_the_clip() {
        let (mut s, ids) = session_of(&["Whole", "Tail", "Head"]);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] };
        let source = soundcraft_engine::io::add_source(&mut s, "Take", audio, None, soundcraft_model::FileFormat::Wav);
        s.pool.discard(source);
        let file = s.sources.iter_mut().find(|src| src.id == source).unwrap();
        file.sample_rate = 96_000;
        file.frames = 200;
        let track = s.tracks[0].id;
        let clips = &mut s.track_mut(track).unwrap().playlist_mut().unwrap().clips;
        for (c, offset) in clips.iter_mut().zip([0, 0, 1]) {
            c.content = soundcraft_model::ClipContent::Audio { source, offset };
        }
        clips[1].length = 99;
        clips[2].length = 99;
        let labels = subset_labels(&s);
        assert!(!labels.contains_key(&ids[0]));
        assert!(labels.contains_key(&ids[1]));
        assert!(labels.contains_key(&ids[2]));
    }

    #[test]
    fn a_whole_stretched_recording_keeps_its_name_but_either_trim_marks_it() {
        let (mut s, ids) = session_of(&["Kick", "Snare", "Tom", "Missing", "Short"]);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 50]] };
        let source = soundcraft_engine::io::add_source(&mut s, "Take", audio, None, soundcraft_model::FileFormat::Wav);
        let t = s.tracks[0].id;
        let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
        for (c, offset) in clips.iter_mut().zip([0, 1, 0, 0, 0]) {
            c.content = soundcraft_model::ClipContent::Audio { source, offset };
            c.stretch = 2.0;
        }
        clips[1].length = 99;
        clips[2].length = 99;
        clips[4].length = 97;
        clips[3].content = soundcraft_model::ClipContent::Audio { source: SourceId(999), offset: 1 };
        let labels = clip_labels(&s);
        let names: Vec<_> = s.tracks[0].clips().iter().zip(&ids).map(|(c, id)| labels.get(id).copied().unwrap_or_default().shown(&c.name)).collect();
        assert_eq!(names, ["Kick", "Snare (subset)", "Tom (subset)", "Missing", "Short (subset)"]);
    }

    #[test]
    fn subset_labels_avoid_both_literal_names_and_numbers_given_to_other_rows() {
        for names in
            [["Kick", "Kick (subset)", "Kick (subset) (1)"], ["Kick", "Kick (subset)", "Kick (subset)"], ["Kick (subset)", "Kick (subset)", "Kick"]]
        {
            let (mut s, ids) = session_of(&names);
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 200]] };
            let source = soundcraft_engine::io::add_source(&mut s, "Kick", audio, None, soundcraft_model::FileFormat::Wav);
            let t = s.tracks[0].id;
            let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
            let part = clips.iter_mut().find(|c| c.name == "Kick").unwrap();
            part.content = soundcraft_model::ClipContent::Audio { source, offset: 0 };
            let labels = clip_labels(&s);
            let shown: Vec<_> = names.iter().zip(&ids).map(|(n, id)| labels.get(id).copied().unwrap_or_default().shown(n)).collect();
            assert_eq!(shown.iter().collect::<std::collections::HashSet<_>>().len(), 3, "{shown:?}");
            for name in shown.iter().filter(|name| name.contains(") (")) {
                assert_eq!(clip_rows(&s, &name.to_lowercase(), ALL, &labels).len(), 1, "{name}");
            }
            assert_eq!(s.tracks[0].clips().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), names);
        }
    }

    #[test]
    fn a_full_video_is_whole_even_with_an_audio_stretch_setting() {
        use soundcraft_model::VideoSource;
        let mut s = Session::default();
        let id = SourceId(s.alloc());
        s.videos.push(VideoSource {
            id,
            name: "Take.mov".into(),
            path: "Take.mov".into(),
            width: 1920,
            height: 1080,
            frame_rate: 24.0,
            duration: 1.0,
            codec: "hevc".into(),
            offline: None,
        });
        let t = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
        let full = s.sample_rate.samples(1.0);
        for stretch in [0.5, 1.0, 2.0] {
            for (offset, length, subset) in [(0, full, false), (0, full - 1, true), (1, full - 1, true), (0, full + 1, false)] {
                let mut c = Clip::video(s.new_clip_id(), "Take", id, offset, 100, length);
                c.stretch = stretch;
                let key = c.id.0;
                s.track_mut(t).unwrap().playlist_mut().unwrap().clips = vec![c];
                assert_eq!(subset_labels(&s).contains_key(&key), subset, "offset {offset}, length {length}, stretch {stretch}");
            }
        }
    }

    #[test]
    fn a_long_name_is_shortened_but_its_number_stays_whole() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let own = "A very long take name recorded late at night";
            let shown = row_name(own, Some(12));
            let fit = |room| row_galleys(ui.painter(), &shown, own, regular(11.0), egui::Color32::WHITE, room);
            let (head, tail) = fit(80.0);
            assert_eq!(tail.text(), &shown[own.len()..], "the number is laid out whole");
            assert!(head.size().x + tail.size().x <= 80.0 + 0.5, "name and number fit the row together");
            assert!(head.elided, "the name gives way to the number");
            let (head, _) = fit(1000.0);
            assert!(!head.elided, "a name that fits is not shortened");
        });
        output.textures_delta.clear();
    }

    #[test]
    fn a_number_never_repeats_a_name_a_clip_already_has() {
        let names = ["Kick", "Kick", "Kick (1)"];
        let (s, ids) = session_of(&names);
        let labels = clip_labels(&s);
        let shown: Vec<String> = names.iter().zip(&ids).map(|(n, id)| labels.get(id).copied().unwrap_or_default().shown(n)).collect();
        let distinct: std::collections::HashSet<&String> = shown.iter().collect();
        assert_eq!(distinct.len(), shown.len(), "no two rows read the same: {shown:?}");
    }

    #[test]
    fn cached_rows_go_stale_when_the_language_changes() {
        use crate::localization::Language;
        let rows = ClipRows {
            revision: 3,
            filter: "kick".into(),
            kinds: ALL,
            language: Language::default(),
            rows: Default::default(),
            labels: Default::default(),
        };
        assert!(rows.fresh(3, "kick", ALL, Language::default()));
        assert!(!rows.fresh(3, "kick", ALL, Language::SimplifiedChinese), "a new language can need other labels");
        assert!(!rows.fresh(4, "kick", ALL, Language::default()));
    }

    #[test]
    fn the_filter_finds_a_clip_by_its_shown_number() {
        let (s, ids) = session_of(&["Kick", "Kick", "Snare"]);
        let labels = clip_labels(&s);
        let second = labels.get(&ids[1]).copied().unwrap_or_default().shown("Kick").to_lowercase();
        let found: Vec<usize> = clip_rows(&s, &second, ALL, &labels)
            .into_iter()
            .filter_map(|r| match r {
                ClipRow::Clip { clip, .. } => Some(clip),
                ClipRow::Source(_) => None,
            })
            .collect();
        assert_eq!(found, [1], "only the row showing that name: {second}");
    }
}
