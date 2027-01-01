use super::{ClipId, Rect, SoundApp, SourceId, Tokens, Ui, json, panel_header, pos2, rgb, vec2};
use crate::controls::EditorUi as _;
use craft_behavior::{DisplayOrder, ItemSource, Selection, SizeHint};
use craft_ui::contract::{Bind, CollectionEvent, Props as _, ShowCollection as _, Sizing};
use craft_ui::list::{List, ListRow, RowInk};
use std::collections::HashMap;
use std::sync::Arc;

/// The height of a row, in points: as far apart as the rows of the Tracks list.
const ROW_HEIGHT: f32 = 21.0;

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
    rows: Arc<Vec<ClipRow>>,
    labels: Arc<HashMap<u64, Label>>,
    keys: Arc<RowKeys>,
}

/// A row by what it shows, which stays the same while the list is filtered or rebuilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RowKey {
    Source(u64),
    Clip(u64),
}

/// The keys of the rows in list order, and where each one is.
#[derive(Default)]
struct RowKeys {
    order: Vec<RowKey>,
    at: HashMap<RowKey, usize>,
}

impl RowKeys {
    /// The keys of `rows`. A row whose key an earlier row has is taken out of `rows`: the list needs each key once.
    fn of(s: &soundcraft_model::Session, rows: &mut Vec<ClipRow>) -> RowKeys {
        let mut keys = RowKeys::default();
        rows.retain(|row| {
            let Some(key) = row.key(s) else { return false };
            if keys.at.contains_key(&key) {
                return false;
            }
            keys.at.insert(key, keys.order.len());
            keys.order.push(key);
            true
        });
        keys
    }
}

impl ClipRow {
    fn key(self, s: &soundcraft_model::Session) -> Option<RowKey> {
        match self {
            ClipRow::Source(at) => s.sources.get(at).map(|x| RowKey::Source(x.id.0)),
            ClipRow::Clip { track, clip } => s.tracks.get(track)?.clips().get(clip).map(|c| RowKey::Clip(c.id.0)),
        }
    }
}

impl DisplayOrder<RowKey> for RowKeys {
    fn len(&self) -> usize {
        self.order.len()
    }

    fn key(&self, at: usize) -> RowKey {
        self.order[at]
    }

    fn index_of(&self, key: &RowKey) -> Option<usize> {
        self.at.get(key).copied()
    }
}

impl ItemSource<RowKey> for RowKeys {
    fn size_hint(&self, _at: usize) -> SizeHint {
        SizeHint::Height(ROW_HEIGHT)
    }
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
            ClipRow::Source(at) => s.sources.get(at).map(|x| (&x.name, json!({"sources": [x.id.0]}), RowKey::Source(x.id.0)))?,
            ClipRow::Clip { track, clip } => {
                s.tracks.get(track)?.clips().get(clip).map(|c| (&c.name, json!({"clips": [c.id.0]}), RowKey::Clip(c.id.0)))?
            }
        };
        name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>().starts_with(text).then(|| (target, name.clone(), params))
    })?;
    app.run("edit.select", params).ok()?;
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("clip_scroll_to"), Some(target)));
    Some(name)
}

/// Clips panel with a filter and a revision-cached list of audio sources and clips.
pub fn clip_list(app: &mut SoundApp, ui: &mut Ui) {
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
    let (rows, labels, keys) = match cached {
        Some(c) => (c.rows, c.labels, c.keys),
        None => {
            let s = app.engine.session();
            let labels = Arc::new(clip_labels(s));
            let mut rows = clip_rows(s, &needle, kinds, &labels);
            let keys = Arc::new(RowKeys::of(s, &mut rows));
            let rows = Arc::new(rows);
            let cache = ClipRows { revision, filter: needle, kinds, language, rows: rows.clone(), labels: labels.clone(), keys: keys.clone() };
            ui.ctx().memory_mut(|m| m.data.insert_temp(rkey, cache));
            (rows, labels, keys)
        }
    };
    let session = app.engine.session();
    if rows.is_empty() && (!session.sources.is_empty() || session.tracks.iter().any(|t| !t.clips().is_empty())) {
        ui.label(crate::localization::text("Nothing to show with this search and these switches."));
    }
    let edit = &session.edit;
    let selected: Vec<RowKey> =
        edit.selected_sources.iter().map(|id| RowKey::Source(id.0)).chain(edit.selected_clips.iter().map(|id| RowKey::Clip(id.0))).collect();
    // The list's own selection is kept while the session still has those rows selected: it knows where a Shift range starts.
    let skey = egui::Id::unique("clip_list_selection");
    let kept = ui.data(|d| d.get_temp::<Selection<RowKey>>(skey)).filter(|kept| kept.items == selected);
    let mut selection = kept.unwrap_or_else(|| Selection::new(selected, None, None));
    let reveal = ui.data_mut(|d| d.remove_temp::<Option<RowKey>>(egui::Id::unique("clip_scroll_to")).flatten());
    let mut list = List::<RowKey>::new(crate::localization::text("Clips"))
        .id_salt("clips_list")
        .sizing(Sizing::Fill)
        .listbox()
        // A click leaves the keyboard with the session, so Space still plays and Delete still clears the selection.
        .focus_on_press(false)
        .selection(Bind::bound(&mut selection))
        // Whole files drag onto tracks.
        .can_drag(|key| matches!(key, RowKey::Source(_)))
        .drag_payload(|drag| match drag.grabbed {
            RowKey::Source(id) => Some(crate::DragSource(id)),
            RowKey::Clip(_) => None,
        });
    if let Some(key) = reveal {
        list = list.reveal(key);
    }
    let out = list.show_items(ui, &*keys, &mut |key, _| clip_row(session, &rows, &labels, &keys, *key));
    // The Edit window's tracks read egui's drag payload; craft-ui keeps the one of its lists in its own drag session.
    if let Some(source) = craft_ui::runtime::drag::active::<crate::DragSource>(ui.ctx()) {
        egui::DragAndDrop::set_payload(ui.ctx(), *source);
    }
    let mut menu = None;
    for event in out.events {
        match event {
            CollectionEvent::Selection { .. } => {
                ui.data_mut(|d| d.insert_temp(skey, selection.clone()));
                select_rows(app, &selection.items);
            }
            // The one selected row clicked again: its clip takes the tracks and the range back.
            CollectionEvent::Picked { key, .. } => select_rows(app, &[key]),
            CollectionEvent::ContextMenu(request) => menu = Some((request.key, request.pointer.unwrap_or(request.at), request.pointer.is_none())),
            _ => {}
        }
    }
    row_menu(app, &out.response, menu);
}

/// The row of `key`: its colour, its name and, after the name, what tells it from other rows of that name. The name gives
/// way in a narrow panel; the rest stays whole.
fn clip_row(s: &soundcraft_model::Session, rows: &[ClipRow], labels: &HashMap<u64, Label>, keys: &RowKeys, key: RowKey) -> ListRow<'static> {
    let row = match keys.index_of(&key).and_then(|at| rows.get(at)) {
        Some(ClipRow::Source(i)) => s.sources.get(*i).map(|src| {
            let name = format!("{} ({}ch)", src.name, src.channels);
            ListRow::new(name).strong(true).label_chip(rgb([150, 150, 150]).into(), "")
        }),
        Some(ClipRow::Clip { track, clip }) => s.tracks.get(*track).and_then(|tr| {
            let c = tr.clips().get(*clip)?;
            let label = labels.get(&c.id.0).copied().unwrap_or_default();
            let shown = label.shown(&c.name);
            // craft-ui paints the text after a name in the dim colour, on a selected row too. Where that does not read, it
            // joins the name and takes its colour; a name too long is then cut in the middle, so its number still shows.
            let t = Tokens::current();
            let dim_reads = if s.edit.selected_clips.contains(&c.id) {
                t.on_row(t.text_dim, 4.5) == t.text_dim
            } else {
                crate::theme::contrast_ratio(t.text_dim, t.panel_bg) >= 4.5
            };
            let (name, mark) = if dim_reads { name_and_mark(&shown, &c.name) } else { (shown.as_str(), "") };
            let mut row = ListRow::new(name.to_owned()).label_chip(rgb(c.color.unwrap_or(tr.color)).into(), "").elide_middle(!dim_reads);
            if !mark.is_empty() {
                row = row.trailing(mark.trim_start().to_owned()).trailing_after_label(true);
            }
            Some(row.accessible_name(shown.clone()).ink(if label.subset && dim_reads { RowInk::Muted } else { RowInk::Normal }))
        }),
        None => None,
    };
    row.unwrap_or_else(ListRow::spacer).option()
}

/// Selects the files and clips of these rows.
fn select_rows(app: &mut SoundApp, keys: &[RowKey]) {
    let (mut sources, mut clips) = (Vec::new(), Vec::new());
    for key in keys {
        match key {
            RowKey::Source(id) => sources.push(*id),
            RowKey::Clip(id) => clips.push(*id),
        }
    }
    let _ = app.run("edit.select", json!({"sources": sources, "clips": clips}));
}

/// The menu of the row `asked` for, and of the row it is open on: the row, where the menu opens, and whether the keyboard
/// asked for it.
fn row_menu(app: &mut SoundApp, list: &egui::Response, asked: Option<(RowKey, egui::Pos2, bool)>) {
    let on = list.id.with("menu_row");
    if let Some((key, ..)) = asked {
        list.ctx.data_mut(|d| d.insert_temp(on, key));
    }
    let Some(key) = list.ctx.data(|d| d.get_temp::<RowKey>(on)) else { return };
    let give_back = app.dialogs.open.is_none();
    crate::widgets::context_menu_at(list, asked.map(|(_, at, by_key)| (at, by_key)), give_back, |ui| row_menu_items(app, ui, key));
}

fn row_menu_items(app: &mut SoundApp, ui: &mut Ui, key: RowKey) {
    if let RowKey::Source(id) = key {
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
    if let RowKey::Clip(id) = key
        && ui.action(crate::localization::text("Auto Rename…")).clicked()
    {
        // The selected clips when the row is one of them, otherwise the row's clip.
        let selected = &app.engine.session().edit.selected_clips;
        let clips = if selected.contains(&ClipId(id)) { selected.clone() } else { vec![ClipId(id)] };
        app.dialogs.open_auto_rename(&app.engine, clips);
        ui.close();
    }
    if ui.action(crate::localization::text("Clear…")).clicked() {
        let (clips, sources) = match key {
            RowKey::Source(id) => (vec![], vec![SourceId(id)]),
            RowKey::Clip(id) => (vec![ClipId(id)], vec![]),
        };
        app.dialogs.open_clear(&app.engine, clips, sources);
        ui.close();
    }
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

/// A shown name as the clip's own name and what the list adds after it (the subset marker and the duplicate number). A
/// shown name that doesn't start with the clip's name (a translation that puts the number first) stays in one piece.
fn name_and_mark<'a>(shown: &'a str, own: &str) -> (&'a str, &'a str) {
    match shown.strip_prefix(own) {
        Some(_) if !own.is_empty() => shown.split_at(own.len()),
        _ => (shown, ""),
    }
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
    fn the_number_is_kept_apart_from_the_name_it_follows() {
        let shown = row_name("Take", Some(12));
        let (name, mark) = name_and_mark(&shown, "Take");
        assert_eq!(name, "Take");
        assert_eq!(format!("{name}{mark}"), shown, "nothing of the shown name is lost");
        assert_eq!(name_and_mark("12. Take", "Take"), ("12. Take", ""), "a number before the name stays with it");
        assert_eq!(name_and_mark("", ""), ("", ""));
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
            keys: Default::default(),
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
