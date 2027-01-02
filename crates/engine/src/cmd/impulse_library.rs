//! A folder of impulse responses for the Convolution Reverb: `mix.impulse_list` says what is in it, and
//! `mix.impulse_step` loads the next or the previous one in the same order, so a whole library can
//! be tried without a file dialog for each response.
use super::impulse::{MAX_IMPULSE_VALUES, Set, check_channels, load_file, reverb_slot, set_of, unfit};
use super::{CommandSpec, always, bad, has_selection, str_param};

use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Session, Source, SourceId, TrackId};
use std::collections::HashMap;
use std::collections::btree_map::{BTreeMap, Entry};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const LIST: &str = "mix.impulse_list";
const STEP: &str = "mix.impulse_step";

/// Most files and folders looked at: a folder with more is a disk, not a library of responses.
const MAX_LOOKED_AT: usize = 50_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "mix.impulse_list", "List Impulse Responses", [], None, "{folder}: the audio files in the folder and the folders in it, in the order mix.impulse_step goes through them. A folder with one response goes by the folder's name, and the four mono files of a true-stereo set are one response → {responses: [{name, category?, path, error?}]} (`category`: the top-level folder; `error`: why it can't be loaded)", always, list),
        cmd!(
            noundo
            "mix.impulse_step",
            "Browse Impulse Responses",
            [],
            None,
            "{track?, slot, folder, by?: 1}: the Convolution Reverb in that insert slot plays the response `by` places further on in the folder (negative: back), in the order of mix.impulse_list, and stops at its ends. Files that can't be loaded are passed over. Steps in a row are one undo step → the result of mix.impulse_load, and {path, place, of, skipped: [reason]} (`place`: its number in the list, `of` how many there are), with `source` null when there was none to go to",
            has_selection,
            step
        ),
    ]
}

/// One response of a library.
struct Response {
    /// Its file; for a true-stereo set the first of the four.
    path: PathBuf,
    /// The set, where all four files are there.
    set: Option<Set>,
    /// Its place in the library: the folders it is in, then its name.
    place: Vec<String>,
    /// Why it can't be loaded, with its name, when that is known without opening it.
    error: Option<String>,
}

impl Response {
    /// What the session calls it once it is loaded. With its folders it is found again after a save,
    /// when its source names the session's own copy, also where every folder holds a `Close.wav`.
    fn label(&self) -> String {
        self.place.join("/")
    }

    /// What the session calls it when it is loaded by itself, with `mix.impulse_load`.
    fn own_name(&self) -> Option<&std::ffi::OsStr> {
        self.set.as_ref().map_or(self.path.as_path(), |(name, _)| Path::new(name)).file_stem()
    }

    fn json(&self) -> Value {
        let (category, name) = match self.place.as_slice() {
            [category, name @ ..] if !name.is_empty() => (Some(category), name.join("/")),
            _ => (None, self.label()),
        };
        let mut v = json!({"name": name, "path": self.path.to_string_lossy()});
        if let Some(category) = category {
            v["category"] = json!(category);
        }
        if let Some(error) = &self.error {
            v["error"] = json!(error);
        }
        v
    }
}

fn folder_param<'a>(cmd: &str, p: &'a Value) -> Result<&'a Path> {
    str_param(p, "folder").filter(|f| !f.trim().is_empty()).map(Path::new).ok_or_else(|| bad(cmd, "`folder` required"))
}

fn list(_: &mut Engine, p: &Value) -> Result<Value> {
    let found = responses(folder_param(LIST, p)?)?;
    Ok(json!({"responses": found.iter().map(Response::json).collect::<Vec<_>>()}))
}

/// The responses in `library`, in order: by name, folder by folder.
fn responses(library: &Path) -> Result<Vec<Response>> {
    crate::file_access::check_read(library).map_err(EngineError::Io)?;
    if !crate::io::folder_found(library) {
        return Err(EngineError::Io(format!("{}: no such folder", library.display())));
    }
    let mut found = Vec::new();
    let mut folders = vec![library.to_path_buf()];
    let mut looked_at = 0;
    while let Some(folder) = folders.pop() {
        let (files, inner) = match crate::io::folder_contents(&folder) {
            Ok(contents) => contents,
            // The rest of the library is still of use: the folder is listed with the reason.
            Err(e) if folder != library => {
                found.push(Response { place: place_in(library, &folder), path: folder, set: None, error: Some(e.to_string()) });
                continue;
            }
            Err(e) => return Err(e),
        };
        looked_at += files.len() + inner.len();
        if looked_at > MAX_LOOKED_AT {
            let n = MAX_LOOKED_AT;
            return Err(EngineError::Io(format!("{}: more than {n} files; choose the folder with the impulse responses", library.display())));
        }
        folders.extend(inner.into_iter().filter(|f| !hidden(f)));
        found.extend(in_folder(library, files.into_iter().filter(|f| !hidden(f) && is_audio(f))));
    }
    name_by_folder(library, &mut found);
    found.sort_by_cached_key(|r| (r.place.iter().map(|part| part.to_lowercase()).collect::<Vec<_>>(), r.path.clone()));
    Ok(found)
}

/// Hidden files are no responses: macOS leaves a `._Hall.wav` beside each `Hall.wav` on some disks.
fn hidden(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

fn is_audio(path: &Path) -> bool {
    path.extension().is_some_and(|x| craft_audio::DECODE_EXTENSIONS.iter().any(|known| x.eq_ignore_ascii_case(known)))
}

/// The names that lead from `library` to `path`.
fn place_in(library: &Path, path: &Path) -> Vec<String> {
    path.strip_prefix(library).unwrap_or(path).iter().map(|part| part.to_string_lossy().into_owned()).collect()
}

/// The audio files of one folder as responses. Four mono files that make one true-stereo response
/// are one entry.
fn in_folder(library: &Path, files: impl Iterator<Item = PathBuf>) -> Vec<Response> {
    let mut found = Vec::new();
    let mut sets: BTreeMap<String, BTreeMap<[char; 2], (PathBuf, Vec<String>)>> = BTreeMap::new();
    for path in files {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut place = place_in(library, &path);
        place.pop();
        place.push(stem.clone());
        // (the same part a second time, as a WAV and as a FLAC, is a response of its own)
        if let Some((name, part)) = stereo_part(&stem)
            && let Entry::Vacant(free) = sets.entry(name.to_string()).or_default().entry(part)
        {
            free.insert((path, place));
        } else {
            found.push(response(path, place));
        }
    }
    for (name, parts) in sets {
        // Four stereo files with such names are four responses. Only the headers of a set are read.
        let whole = parts.len() == 4 && parts.values().all(|(path, _)| crate::io::probe_file(path).is_ok_and(|info| info.channels == 1));
        for (path, mut place) in parts.into_values() {
            if !whole {
                // A part of a set that can't be loaded is refused here as it is by `mix.impulse_load`.
                let refused = set_of(&path).and_then(|(_, files)| unfit(&files));
                let mut own = response(path, place);
                own.error = own.error.or(refused);
                found.push(own);
                continue;
            }
            place.pop();
            place.push(if name.is_empty() { "LL LR RL RR".to_string() } else { name });
            let name = place.last().map_or("", String::as_str);
            // Other ways of naming them are known here, so that no quarter of a room passes for a response.
            let set = set_of(&path);
            let error = set.is_none().then(|| {
                format!("{name}: four mono files that make one true-stereo response; the Convolution Reverb plays them when their names end in .L.L, .L.R, .R.L and .R.R")
            });
            found.push(Response { path, set, place, error });
            break;
        }
    }
    found
}

fn response(path: PathBuf, place: Vec<String>) -> Response {
    // Commands and sessions keep a path as text.
    let error = path.to_str().is_none().then(|| format!("{}: its path isn't valid Unicode", path.file_name().unwrap_or_default().to_string_lossy()));
    Response { path, set: None, place, error }
}

/// The part of a true-stereo response that a file's name ends with (`.L.R`, `_LR`, `-L-R`), and the
/// name before it.
fn stereo_part(stem: &str) -> Option<(&str, [char; 2])> {
    let between = |c: char| matches!(c, '.' | '_' | '-' | ' ');
    let side = |c: char| Some(c.to_ascii_uppercase()).filter(|c| matches!(c, 'L' | 'R'));
    let mut ends = stem.char_indices().rev();
    let (_, to) = ends.next()?;
    let (at, from) = ends.find(|(_, c)| !between(*c))?;
    let name = &stem[..at];
    let part = [side(from)?, side(to)?];
    (name.is_empty() || name.ends_with(between)).then(|| (name.trim_end_matches(between), part))
}

/// Many libraries keep each response in a folder of its own, beside photos and notes: a folder that
/// holds one response, however deep, gives it its name. No two get the same.
fn name_by_folder(library: &Path, found: &mut [Response]) {
    let mut held: HashMap<Vec<String>, usize> = HashMap::new();
    for r in found.iter() {
        for depth in 1..r.place.len() {
            *held.entry(r.place[..depth].to_vec()).or_default() += 1;
        }
    }
    let mut named: HashMap<Vec<String>, usize> = HashMap::new();
    for r in found.iter_mut() {
        if let Some(depth) = (1..r.place.len()).find(|depth| held.get(&r.place[..*depth]) == Some(&1)) {
            r.place.truncate(depth);
        }
        *named.entry(r.place.clone()).or_default() += 1;
    }
    // `Hall.wav` beside a folder `Hall` with one response, or beside a `Hall.flac`: whole file names
    // tell them apart.
    for r in found.iter_mut().filter(|r| named.get(&r.place).is_some_and(|n| *n > 1)) {
        r.place = place_in(library, &r.path);
    }
}

/// Where in `library` the response `now` is: by its file, or by its name once a save has given it a
/// file of the session's own. Until then a file elsewhere with the same name is another response.
fn position(library: &[Response], now: &Source) -> Option<usize> {
    let find = |is: &dyn Fn(&Response) -> bool| library.iter().position(is);
    let file = Path::new(&now.path);
    let here = find(&|r| r.path == file);
    if here.is_some() || file.is_absolute() {
        return here;
    }
    find(&|r| r.label() == now.name).or_else(|| find(&|r| r.own_name().is_some_and(|name| name == now.name.as_str())))
}

fn step(e: &mut Engine, p: &Value) -> Result<Value> {
    let folder = folder_param(STEP, p)?;
    let by = match p.get("by") {
        None => 1,
        Some(v) => v.as_i64().filter(|by| *by != 0).ok_or_else(|| bad(STEP, "`by` must be a whole number other than 0"))?,
    };
    let (t, slot) = reverb_slot(e, STEP, p)?;
    let library = responses(folder)?;
    if library.is_empty() {
        return Err(EngineError::Io(format!("{}: no audio files", folder.display())));
    }
    let at = played(e, (t, slot)).and_then(|id| match e.impulse_run.as_ref().filter(|run| run.source == Some(id)) {
        // The last step loaded it, so its file is known, also when its source names none or was saved since.
        Some(run) => library.iter().position(|r| r.path == run.file),
        None => position(&library, e.session().source(id)?),
    });
    // What lies ahead, nearest first. A reverb that plays none of them starts from the end it goes from.
    let numbered = library.iter().enumerate();
    let ahead: Vec<(usize, &Response)> =
        if by > 0 { numbered.skip(at.map_or(0, |at| at + 1)).collect() } else { numbered.take(at.unwrap_or(library.len())).rev().collect() };
    // How many to go past, not counting those that are known not to load.
    let loadable = ahead.iter().filter(|(_, r)| r.error.is_none()).count();
    let mut past = usize::try_from(by.unsigned_abs() - 1).unwrap_or(usize::MAX).min(loadable.saturating_sub(1));
    let before = e.session_arc();
    let mut skipped = Vec::new();
    let (passed, onward): (Vec<_>, Vec<_>) = ahead.into_iter().partition(|(_, r)| {
        let pass = past > 0 && r.error.is_none();
        past -= usize::from(pass);
        pass
    });
    // If none loads from there to the end, the farthest one before it that does is as far as it goes.
    for (i, r) in onward.into_iter().chain(passed.into_iter().rev()) {
        match load_response(e, (t, slot), r) {
            Ok(mut loaded) => {
                let place = (i + 1, library.len());
                join_run(e, (t, slot), before, (folder, &r.path, place));
                loaded["path"] = json!(r.path.to_string_lossy());
                loaded["place"] = json!(place.0);
                loaded["of"] = json!(place.1);
                loaded["skipped"] = json!(skipped);
                return Ok(loaded);
            }
            Err(why) => skipped.push(why.to_string()),
        }
    }
    Ok(json!({"track": t, "slot": slot, "source": null, "skipped": skipped}))
}

/// The response the reverb plays.
fn played(e: &Engine, (t, slot): (TrackId, usize)) -> Option<SourceId> {
    e.session().track(t)?.mixer.inserts.get(slot)?.as_ref()?.sample
}

/// Loads `r` into the reverb, or says why not.
fn load_response(e: &mut Engine, reverb: (TrackId, usize), r: &Response) -> Result<Value> {
    if let Some(error) = &r.error {
        return Err(EngineError::Io(error.clone()));
    }
    check_headers(e, r)?;
    load_file(e, reverb, &r.path.to_string_lossy(), r.set.as_ref(), Some(&r.label()))
}

/// Refuses a response whose headers say that it has too many channels or is too long, before it is
/// read whole: a folder may hold a hundred surround files, or, chosen by mistake, hours of audio.
/// What else is wrong with a file, loading it says.
fn check_headers(e: &Engine, r: &Response) -> Result<()> {
    let files = r.set.as_ref().map_or(std::slice::from_ref(&r.path), |(_, files)| files);
    let (mut seconds, mut channels) = (0.0_f64, 0.0);
    for file in files {
        let Ok(info) = crate::io::probe_file(file) else { return Ok(()) };
        check_channels(&file.file_name().unwrap_or_default().to_string_lossy(), info.channels)?;
        // A set is as long as the longest of its files.
        seconds = seconds.max(info.duration_secs());
        channels += f64::from(info.channels);
    }
    if seconds * e.session().sample_rate.as_f64() * channels <= MAX_IMPULSE_VALUES as f64 {
        return Ok(());
    }
    Err(EngineError::Io(format!("{}: too long for an impulse response", r.path.file_name().unwrap_or_default().to_string_lossy())))
}

/// Steps in a row through the responses of one reverb.
pub(crate) struct Run {
    reverb: (TrackId, usize),
    /// The document the run's undo step restores.
    start: Arc<Session>,
    /// The document its last step left.
    left: Arc<Session>,
    /// The response its last step loaded, and its file.
    source: Option<SourceId>,
    file: PathBuf,
    /// The folder that response is from, its number there and how many there are.
    folder: PathBuf,
    place: (usize, usize),
}

/// Takes `had`, which a reverb no longer plays, out of the session if a step brought it in, in any
/// reverb, and nothing else uses it: a clip (one on the clipboard too), another plugin, the room tone or a
/// track preset. So trying fifty responses leaves one, and one from before the steps stays. Its file,
/// if it was saved, stays on disk.
pub(super) fn drop_tried(e: &mut Engine, had: SourceId) {
    let s = e.session();
    // (Undo frees the number of a source: only the audio tells that this is the one a step loaded)
    let tried = s.pool.get(had).is_some_and(|audio| e.impulses_tried.get(&had).is_some_and(|t| std::ptr::eq(t.as_ptr(), Arc::as_ptr(audio))));
    let used = s.clips_using(had).next().is_some()
        || s.tracks.iter().flat_map(crate::plugin_sources).any(|played| played == had)
        || s.room_tone.is_some_and(|tone| tone.source == had)
        || e.clipboard.tracks.iter().flatten().any(|clip| clip.source() == Some(had));
    if !tried || used {
        return;
    }
    // Undo can bring it back. It stays in `impulses_tried` for that, until the history lets go of it (`join_run`).
    let s = e.session_mut();
    s.sources.retain(|x| x.id != had);
    s.pool.discard(had);
    s.edit.selected_sources.retain(|x| *x != had);
}

impl Engine {
    /// Where in `folder` the impulse response `source` is, if `mix.impulse_step` loaded it from there
    /// last: its number, and how many there are.
    pub fn impulse_place(&self, source: SourceId, folder: &Path) -> Option<(usize, usize)> {
        self.impulse_run.as_ref().filter(|run| run.source == Some(source) && run.folder == folder).map(|run| run.place)
    }
}

/// Puts the step from `before` into the history. Steps in a row are one undo step, which brings back
/// the response from before them: trying fifty must not push fifty other edits out of the history.
/// Any other change to the document in between starts a new one.
fn join_run(e: &mut Engine, reverb: (TrackId, usize), before: Arc<Session>, (folder, file, place): (&Path, &Path, (usize, usize))) {
    let joined = e.impulse_run.take().filter(|run| {
        run.reverb == reverb
            && e.redo.is_empty()
            && e.undo.last().is_some_and(|last| Arc::ptr_eq(&last.doc, &run.start))
            && crate::same_document(&run.left, &before)
    });
    let start = joined.map_or_else(
        || {
            e.push_undo("Browse Impulse Responses", Arc::clone(&before));
            Arc::clone(&before)
        },
        |run| run.start,
    );
    let (left, source) = (e.session_arc(), played(e, reverb));
    if let Some((id, audio)) = source.and_then(|id| Some((id, Arc::downgrade(left.pool.get(id)?)))) {
        // What was dropped with its undo step can't come back.
        e.impulses_tried.retain(|_, audio| audio.strong_count() > 0);
        e.impulses_tried.insert(id, audio);
    }
    e.impulse_run = Some(Run { reverb, start, left, source, file: file.to_path_buf(), folder: folder.to_path_buf(), place });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::Engine;
    use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
    use serde_json::{Value, json};
    use soundcraft_model::{Clip, SourceId};
    use std::path::Path;

    /// Writes a generated response (a click, no recorded sound) of `channels` channels as a WAV.
    fn wav(path: &Path, channels: usize) {
        let mut one = vec![0.0; 480];
        one[0] = 0.8;
        write(path, 48_000, vec![one; channels]);
    }

    fn write(path: &Path, sample_rate: u32, channels: Vec<Vec<f32>>) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
        std::fs::write(path, craft_audio::encode(&AudioBuffer { sample_rate, channels }, &opts).unwrap()).unwrap();
    }

    /// Writes the four mono files of a true-stereo set, each with its click in another place.
    fn set(folder: &Path, name: &str, rate: u32) {
        for (end, at) in [("L.L", 1000), ("L.R", 2000), ("R.L", 3000), ("R.R", 4000)] {
            let mut one = vec![0.0; 4800];
            one[at] = 0.5;
            write(&folder.join(format!("{name}.{end}.wav")), rate, vec![one]);
        }
    }

    /// A folder with a response at each of `files`: a mono one where the name is that of a part of a set, else a stereo one.
    fn library(files: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in files.iter().map(|f| d.path().join(f)) {
            let part = super::stereo_part(f.file_stem().unwrap().to_str().unwrap()).is_some();
            wav(&f, if part { 1 } else { 2 });
        }
        d
    }

    /// A session with the Convolution Reverb in the first insert slot of its one track.
    fn reverb() -> (Engine, u64) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Dialog"})).unwrap();
        let t = e.session().tracks.last().unwrap().id.0;
        e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 0})).unwrap();
        (e, t)
    }

    fn step(e: &mut Engine, t: u64, folder: &Path, by: i64) -> Value {
        e.execute("mix.impulse_step", &json!({"track": t, "slot": 0, "folder": folder.to_string_lossy(), "by": by})).unwrap()
    }

    fn response(e: &Engine) -> Option<SourceId> {
        e.session().tracks.last().unwrap().mixer.inserts[0].as_ref().unwrap().sample
    }

    /// The name of the response the reverb plays.
    fn playing(e: &Engine) -> Option<String> {
        response(e).and_then(|id| e.session().source(id)).map(|s| s.name.clone())
    }

    #[test]
    fn the_library_lists_folders_in_order_and_skips_what_is_not_audio() {
        let d = library(&[
            "Rooms/hall/IR.wav",
            "Rooms/Attic.wav",
            "Rooms/Cellar/close.wav",
            "Rooms/Cellar/far.wav",
            "Tunnel/48k/IR.wav",
            "Rooms/._Attic.wav",
            "Tunnel/.trash/old.wav",
            "Church.wav",
            "Sets/Nave.L.L.wav",
            "Sets/Nave.L.R.wav",
            "Sets/Nave.R.L.wav",
            "Sets/Nave.R.R.wav",
            "Sets/Pair_LL.wav",
            "Sets/Vault_LL.wav",
            "Sets/Vault_LR.wav",
            "Sets/Vault_RL.wav",
            "Sets/Vault_RR.wav",
        ]);
        std::fs::write(d.path().join("Rooms/hall/notes.txt"), b"a photo and some notes").unwrap();
        let r = Engine::default().execute("mix.impulse_list", &json!({"folder": d.path().to_string_lossy()})).unwrap();
        let listed: Vec<_> = r["responses"].as_array().unwrap().iter().map(|r| (r["category"].as_str(), r["name"].as_str().unwrap())).collect();
        assert_eq!(
            listed,
            [
                (None, "Church"),
                (Some("Rooms"), "Attic"),
                (Some("Rooms"), "Cellar/close"),
                (Some("Rooms"), "Cellar/far"),
                (Some("Rooms"), "hall"),
                (Some("Sets"), "Nave"),
                (Some("Sets"), "Pair_LL"),
                (Some("Sets"), "Vault"),
                (None, "Tunnel"),
            ]
        );
        let refused: Vec<_> = r["responses"].as_array().unwrap().iter().filter(|r| r["error"].is_string()).map(|r| r["name"].clone()).collect();
        assert_eq!(refused, ["Vault"], "four files for one response, under names that don't load as a set, say so");
    }

    #[test]
    fn stepping_goes_from_one_folder_into_the_next_and_stops_at_the_ends() {
        let d = library(&["A/one.wav", "A/two.wav", "B/four.wav", "B/three.wav"]);
        // Neither can be loaded: one is no audio, one has more channels than the reverb plays.
        std::fs::write(d.path().join("B/broken.wav"), b"not audio").unwrap();
        wav(&d.path().join("B/a surround.wav"), 6);
        let (mut e, t) = reverb();
        let mut names = Vec::new();
        for by in [1, 1, 1, 1] {
            let r = step(&mut e, t, d.path(), by);
            names.push((r["name"].as_str().unwrap().to_string(), r["skipped"].as_array().unwrap().len()));
        }
        assert_eq!(names, [("A/one".into(), 0), ("A/two".into(), 0), ("B/four".into(), 2), ("B/three".into(), 0)]);
        let undo = e.undo_history().len();
        let end = step(&mut e, t, d.path(), 1);
        assert!(end["source"].is_null(), "{end}");
        assert_eq!((playing(&e).as_deref(), e.undo_history().len()), (Some("B/three"), undo), "at the end nothing changes");
        step(&mut e, t, d.path(), -2);
        assert_eq!(playing(&e).as_deref(), Some("A/two"));
        step(&mut e, t, d.path(), -10);
        assert_eq!(playing(&e).as_deref(), Some("A/one"), "a step past the end goes to the end");
        std::fs::write(d.path().join("C.wav"), b"not audio").unwrap();
        step(&mut e, t, d.path(), 10);
        assert_eq!(playing(&e).as_deref(), Some("B/three"), "also when the last file can't be loaded");
        step(&mut e, t, d.path(), -10);
        assert!(step(&mut e, t, d.path(), -1)["source"].is_null());
        // A reverb with no response from the folder starts from the end it goes from.
        e.execute("mix.impulse_clear", &json!({"track": t, "slot": 0})).unwrap();
        step(&mut e, t, d.path(), -1);
        assert_eq!(playing(&e).as_deref(), Some("B/three"));
    }

    #[test]
    fn trying_many_responses_leaves_the_last_one_and_one_undo_step() {
        let files: Vec<String> = (10..30).map(|n| format!("room {n}.wav")).collect();
        let d = library(&files.iter().map(String::as_str).collect::<Vec<_>>());
        let mine = tempfile::tempdir().unwrap();
        wav(&mine.path().join("mine.wav"), 1);
        let (mut e, t) = reverb();
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": mine.path().join("mine.wav").to_string_lossy()})).unwrap();
        let undo = e.undo_history().len();
        for _ in &files {
            step(&mut e, t, d.path(), 1);
        }
        assert_eq!(playing(&e).as_deref(), Some("room 29"));
        let held = |e: &Engine| (e.session().sources.len(), e.session().pool.ids().count());
        assert_eq!(held(&e), (2, 2), "the last one, and the one from before");
        assert_eq!(e.undo_history().len(), undo + 1);
        // Another edit ends the run: the next step is an undo step of its own.
        e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "mix", "value": 40.0})).unwrap();
        step(&mut e, t, d.path(), -1);
        assert_eq!((e.undo_history().len(), held(&e)), (undo + 3, (2, 2)));
        assert!(e.undo());
        assert_eq!(playing(&e).as_deref(), Some("room 29"));
        assert!(e.undo() && e.undo());
        assert_eq!(playing(&e).as_deref(), Some("mine"), "back to the response from before the run");
        assert!(e.session().pool.get(response(&e).unwrap()).is_some(), "with its audio");
        // A step after Undo doesn't join the run that was undone.
        step(&mut e, t, d.path(), 1);
        assert!(e.undo());
        assert_eq!(playing(&e).as_deref(), Some("mine"));
    }

    #[test]
    fn a_replaced_response_that_something_else_uses_stays() {
        let d = library(&["a.wav", "b.wav", "c.wav", "d.wav"]);
        let (mut e, t) = reverb();
        // One is on the timeline, one is played by a copy of the reverb, one is on the clipboard.
        step(&mut e, t, d.path(), 1);
        let on_timeline = response(&e).unwrap();
        let s = e.session_mut();
        let id = s.new_clip_id();
        s.tracks.last_mut().unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "a", on_timeline, 0, 0, 480));
        step(&mut e, t, d.path(), 1);
        let in_a_copy = response(&e).unwrap();
        let copy = e.session().tracks.last().unwrap().mixer.inserts[0].clone();
        e.session_mut().tracks.last_mut().unwrap().mixer.inserts[1] = copy;
        step(&mut e, t, d.path(), 1);
        let copied = response(&e).unwrap();
        e.clipboard.tracks = vec![vec![Clip::audio(id, "c", copied, 0, 0, 480)]];
        step(&mut e, t, d.path(), 1);
        for (id, kept) in [(on_timeline, "a"), (in_a_copy, "b"), (copied, "c")] {
            assert_eq!(e.session().source(id).map(|s| s.name.as_str()), Some(kept));
            assert!(e.session().pool.contains(id), "{kept} keeps its audio");
        }
    }

    /// Undo brings back a response that a step had taken out. Replaced again, it goes again.
    #[test]
    fn a_response_that_undo_brought_back_goes_when_a_step_replaces_it() {
        let d = library(&["a.wav", "b.wav"]);
        let (mut e, t) = reverb();
        step(&mut e, t, d.path(), 1);
        // The change in between makes the next step an undo step of its own.
        e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "mix", "value": 40.0})).unwrap();
        for _ in 0..3 {
            step(&mut e, t, d.path(), 1);
            assert_eq!((playing(&e).as_deref(), e.session().sources.len()), (Some("b"), 1), "a is gone");
            assert!(e.undo());
            assert_eq!((playing(&e).as_deref(), e.session().sources.len()), (Some("a"), 1));
            assert!(e.session().pool.contains(response(&e).unwrap()), "with its audio");
        }
    }

    /// Only the response a track preset names has to stay in the session, not one that another track is trying.
    #[test]
    fn saving_a_preset_of_another_track_keeps_nothing_of_the_one_that_is_trying_responses() {
        let d = library(&["a.wav", "b.wav"]);
        let (mut e, t) = reverb();
        step(&mut e, t, d.path(), 1);
        e.execute("track.new", &json!({"name": "Music"})).unwrap();
        let other = e.session().tracks.iter().map(|x| x.id.0).find(|id| *id != t).unwrap();
        e.execute("track.save_preset", &json!({"path": d.path().join("music.json").to_string_lossy(), "track": other})).unwrap();
        step(&mut e, t, d.path(), 1);
        let names: Vec<_> = e.session().sources.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["b"], "a was only tried");
    }

    /// Four stereo files named like the parts of a true-stereo response are four responses.
    #[test]
    fn stereo_files_named_like_a_set_are_responses_of_their_own() {
        let files = ["Nave.L.L.wav", "Nave.L.R.wav", "Nave.R.L.wav", "Nave.R.R.wav"];
        let d = library(&files);
        files.iter().for_each(|file| wav(&d.path().join(file), 2));
        let (mut e, t) = reverb();
        for (i, file) in files.iter().enumerate() {
            let r = step(&mut e, t, d.path(), 1);
            assert_eq!((r["place"].as_u64(), r["of"].as_u64()), (Some(i as u64 + 1), Some(4)), "{r}");
            assert_eq!(r["path"].as_str(), d.path().join(file).to_str(), "{r}");
        }
    }

    /// With one stereo file among three mono ones, only that one is a response: each of the others is a quarter of one.
    #[test]
    fn a_step_goes_past_the_mono_files_of_a_set_with_a_stereo_one() {
        let d = library(&["Nave.L.L.wav", "Nave.L.R.wav", "Nave.R.L.wav", "Nave.R.R.wav"]);
        wav(&d.path().join("Nave.R.L.wav"), 2);
        let (mut e, t) = reverb();
        let r = step(&mut e, t, d.path(), 1);
        assert_eq!(r["path"].as_str(), d.path().join("Nave.R.L.wav").to_str(), "{r}");
        assert!(r["skipped"].as_array().is_some_and(|s| s.len() == 2 && s[0].to_string().contains("Nave.R.L.wav: 2 channels")), "{r}");
    }

    #[test]
    fn a_step_goes_past_the_files_of_an_incomplete_set() {
        let d = library(&["Hall.L.L.wav", "Hall.R.R.wav", "Room.L.L.wav"]);
        let (mut e, t) = reverb();
        let r = step(&mut e, t, d.path(), 1);
        // A file with none of the others beside it is a response of its own.
        assert_eq!(r["path"].as_str(), d.path().join("Room.L.L.wav").to_str(), "{r}");
        assert_eq!(r["skipped"].as_array().map(Vec::len), Some(2), "{r}");
    }

    /// A track preset describes a response and holds no audio: it needs the response to stay in the session.
    #[test]
    fn a_track_preset_brings_back_the_response_it_was_saved_with() {
        let d = library(&["a.wav", "b.wav", "c.wav"]);
        let preset = json!({"path": d.path().join("room.json").to_string_lossy()});
        for by_step in [true, false] {
            let (mut e, t) = reverb();
            let load = |e: &mut Engine, file: &str| {
                e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": d.path().join(file).to_string_lossy()})).unwrap();
            };
            if by_step {
                step(&mut e, t, d.path(), 1);
            } else {
                load(&mut e, "a.wav");
            }
            e.execute("track.save_preset", &json!({"path": preset["path"], "track": t, "replace": true})).unwrap();
            step(&mut e, t, d.path(), 1);
            load(&mut e, "c.wav");
            assert_eq!(e.session().sources.len(), 2, "the one in between is gone");
            e.execute("track.load_preset", &json!({"path": preset["path"], "tracks": [t]})).unwrap();
            assert_eq!(playing(&e).as_deref(), Some("a"));
            assert!(e.session().pool.contains(response(&e).unwrap()), "with its audio");
        }
    }

    /// A preset from another session finds a response that a step brought in. Once the next step, or Undo, took it out, the
    /// reverb loads without one and the result names it: no other response of the folder stands in, also under its number.
    #[test]
    fn a_track_preset_never_plays_another_response_for_one_the_steps_left_behind() {
        let d = tempfile::tempdir().unwrap();
        // Three sounds of one length, at another rate than either session's.
        let sound = |at: usize| {
            let mut one = vec![0.0; 960];
            one[at] = 0.8;
            AudioBuffer { sample_rate: 96_000, channels: vec![one] }
        };
        for (file, at) in [("a.wav", 100), ("b.wav", 200), ("c.wav", 300)] {
            let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
            std::fs::write(d.path().join(file), craft_audio::encode(&sound(at), &opts).unwrap()).unwrap();
        }
        let preset = d.path().join("b.json").to_string_lossy().into_owned();
        let (mut other, t) = reverb();
        other.session_mut().sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
        step(&mut other, t, d.path(), 2);
        other.execute("track.save_preset", &json!({"path": preset, "track": t})).unwrap();

        let (mut e, t) = reverb();
        let load = |e: &mut Engine| {
            let r = e.execute("track.load_preset", &json!({"path": preset, "tracks": [t]})).unwrap();
            (playing(e), r["missing_samples"].clone())
        };
        let undo = e.undo_history().len();
        step(&mut e, t, d.path(), 2);
        let b = response(&e).unwrap();
        assert_eq!(load(&mut e), (Some("b".into()), Value::Null));
        step(&mut e, t, d.path(), 1);
        assert_eq!(playing(&e).as_deref(), Some("c"));
        assert!(e.session().source(b).is_none(), "the step took it out");
        assert_eq!(load(&mut e), (None, json!(["b"])));

        // Undo frees the number of b, and another sound comes in under it.
        while e.undo_history().len() > undo {
            assert!(e.undo());
        }
        let file = d.path().join("c.wav").to_string_lossy().into_owned();
        let c = crate::io::add_source(e.session_mut(), "c.wav", sound(300), Some(&file), soundcraft_model::FileFormat::Wav);
        assert_eq!(c, b, "the test wants the same number");
        assert_eq!(load(&mut e), (None, json!(["b"])));
    }

    /// Comparing two reverbs, or taking the steps back and forth, leaves no more behind than going on
    /// in one of them.
    #[test]
    fn trying_responses_on_two_reverbs_in_turn_or_after_a_redo_leaves_only_what_plays() {
        let d = library(&["a.wav", "b.wav", "c.wav", "d.wav", "e.wav"]);
        let (mut e, t) = reverb();
        e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 1})).unwrap();
        let names = |e: &Engine| e.session().sources.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        for _ in 0..4 {
            for slot in [0, 1] {
                e.execute("mix.impulse_step", &json!({"track": t, "slot": slot, "folder": d.path().to_string_lossy()})).unwrap();
            }
        }
        assert_eq!(names(&e), ["d", "d"]);
        assert!(e.undo());
        assert_eq!(names(&e), ["c", "d"], "in the order they were loaded");
        e.execute("edit.redo", &json!({})).unwrap();
        step(&mut e, t, d.path(), 1);
        assert_eq!(names(&e), ["d", "e"]);
        // One loaded by hand is no trial, also under the number that Undo took from one.
        let tried = response(&e).unwrap();
        assert!(e.undo());
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": d.path().join("a.wav").to_string_lossy()})).unwrap();
        assert_eq!(response(&e), Some(tried), "the test wants the same number");
        step(&mut e, t, d.path(), 1);
        assert!(names(&e).contains(&"a".to_string()), "{:?}", names(&e));
    }

    /// While trying, the folder is what tells two files of the same name apart, also after a save.
    #[test]
    fn another_folder_starts_at_its_first_file_after_a_save_too() {
        let files = ["close.wav", "far.wav"];
        let (one, two, saved) = (library(&files), library(&files), tempfile::tempdir().unwrap());
        let (mut e, t) = reverb();
        step(&mut e, t, one.path(), 1);
        e.execute("session.save_as", &json!({"path": saved.path().join("film.scraft").to_string_lossy()})).unwrap();
        let r = step(&mut e, t, two.path(), 1);
        assert_eq!(r["path"].as_str(), two.path().join("close.wav").to_str(), "{r}");
    }

    #[test]
    fn a_step_onto_a_true_stereo_set_loads_all_four_files_and_the_next_goes_on_from_it() {
        let d = library(&["a.wav", "Sets/z.wav"]);
        set(&d.path().join("Sets"), "Nave", 48_000);
        wav(&d.path().join("Sets/One file.wav"), 4);
        let (mut e, t) = reverb();
        step(&mut e, t, d.path(), 1);
        let r = step(&mut e, t, d.path(), 1);
        assert_eq!((r["name"].as_str(), r["channels"].as_u64(), &r["place"], &r["of"]), (Some("Sets/Nave"), Some(4), &json!(2), &json!(4)), "{r}");
        assert_eq!((r["files"].as_array().map(Vec::len), &r["skipped"]), (Some(4), &json!([])), "{r}");
        assert!(r["warning"].as_str().is_some_and(|w| w.contains("stereo track")), "the track is mono: {r}");
        assert_eq!(e.session().sources.len(), 1, "one source holds the set, and the one before it is gone");
        let audio = e.session().pool.get(response(&e).unwrap()).unwrap();
        let clicks: Vec<_> = (0..4).map(|c| audio.channel(c).unwrap().iter().position(|v| *v > 0.1).unwrap()).collect();
        assert_eq!(clicks, [1000, 2000, 3000, 4000], "in the order LL, LR, RL, RR");
        // A set of the same name in another folder is another response: that folder starts at its first.
        let other = library(&["b.wav", "Sets/z.wav"]);
        set(&other.path().join("Sets"), "Nave", 48_000);
        assert_eq!(step(&mut e, t, other.path(), 1)["name"], "b");
        // The next step goes on from a set, also from one that was loaded by itself or that a save renamed.
        step(&mut e, t, d.path(), 2);
        assert_eq!(playing(&e).as_deref(), Some("Sets/Nave"));
        let file = d.path().join("Sets/Nave.R.L.wav");
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": file.to_string_lossy()})).unwrap();
        assert_eq!(playing(&e).as_deref(), Some("Nave"));
        let next = step(&mut e, t, d.path(), 1);
        assert_eq!((next["name"].as_str(), next["channels"].as_u64()), (Some("Sets/One file"), Some(4)), "{next}");
        step(&mut e, t, d.path(), -1);
        let saved = tempfile::tempdir().unwrap();
        let path = saved.path().join("film.scraft");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        e.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!(playing(&e).as_deref(), Some("Sets/Nave"));
        step(&mut e, t, d.path(), 1);
        assert_eq!(playing(&e).as_deref(), Some("Sets/One file"));
    }

    /// No one file holds the audio of a set, so what the step remembers of the four is all that a
    /// session at another rate can find it by.
    #[test]
    fn a_track_preset_saved_after_stepping_finds_a_true_stereo_set_in_any_session_that_has_it() {
        let d = library(&["z.wav"]);
        set(d.path(), "Nave", 96_000);
        let preset = d.path().join("room.json");
        let (mut e, t) = reverb();
        step(&mut e, t, d.path(), 1);
        let r = e.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
        assert!(r.get("warning").is_none(), "{r}");
        step(&mut e, t, d.path(), 1);
        assert_eq!(playing(&e).as_deref(), Some("z"));
        let load = |e: &mut Engine, t: u64| e.execute("track.load_preset", &json!({"path": preset.to_string_lossy(), "tracks": [t]})).unwrap();
        let r = load(&mut e, t);
        assert_eq!((playing(&e).as_deref(), r.get("missing_samples")), (Some("Nave"), None), "the preset kept it in the session: {r}");
        // A session at another rate that has the set, and one that doesn't.
        for (steps, held, missing) in [(1, Some("Nave"), None), (2, None, Some(json!(["Nave"])))] {
            let (mut other, u) = reverb();
            other.session_mut().sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
            step(&mut other, u, d.path(), steps);
            let r = load(&mut other, u);
            assert_eq!((playing(&other).as_deref(), r.get("missing_samples")), (held, missing.as_ref()), "{r}");
        }
    }

    #[test]
    fn a_step_says_where_it_is_and_what_it_passed_over() {
        let d = library(&["a.wav", "Nave_LL.wav", "Nave_LR.wav", "Nave_RL.wav", "Nave_RR.wav", "z.wav"]);
        let (mut e, t) = reverb();
        let first = step(&mut e, t, d.path(), 1);
        assert_eq!((&first["place"], &first["of"], &first["skipped"]), (&json!(1), &json!(3), &json!([])));
        let r = step(&mut e, t, d.path(), 1);
        assert_eq!((r["name"].as_str(), &r["place"]), (Some("z"), &json!(3)));
        let skipped = r["skipped"].as_array().unwrap();
        assert!(skipped.len() == 1 && skipped[0].as_str().unwrap().starts_with("Nave: four mono files"), "{r}");
        let source = response(&e).unwrap();
        assert_eq!(e.impulse_place(source, d.path()), Some((3, 3)));
        assert_eq!(e.impulse_place(source, Path::new("another folder")), None);
    }

    /// Nothing of the second folder was heard yet, though its files have the names of the first one's.
    #[test]
    fn another_folder_is_gone_through_from_its_start() {
        let files = ["close.wav", "far.wav"];
        let (one, two) = (library(&files), library(&files));
        let (mut e, t) = reverb();
        for by in [1, 2] {
            step(&mut e, t, one.path(), by);
            let r = step(&mut e, t, two.path(), 1);
            assert_eq!(r["path"].as_str(), two.path().join("close.wav").to_str(), "{r}");
        }
    }

    #[test]
    fn a_file_and_a_folder_of_the_same_name_are_told_apart_after_a_save() {
        let d = library(&["Hall.wav", "Hall/one.wav", "Room/two.wav"]);
        let saved = tempfile::tempdir().unwrap();
        let (mut e, t) = reverb();
        e.execute("session.save_as", &json!({"path": saved.path().join("film.scraft").to_string_lossy()})).unwrap();
        for name in ["Hall/one.wav", "Hall.wav", "Room"] {
            assert_eq!(step(&mut e, t, d.path(), 1)["name"], name);
            e.execute("session.save", &json!({})).unwrap();
        }
    }

    /// A save gives the response a file of the session's own. The next step still goes on from it,
    /// also where the files of all folders have the same names.
    #[test]
    fn stepping_goes_on_from_the_same_place_after_a_save() {
        let d = library(&["Cellar/close.wav", "Cellar/far.wav", "Hall/close.wav", "Hall/far.wav"]);
        let (mut e, t) = reverb();
        step(&mut e, t, d.path(), 3);
        assert_eq!(playing(&e).as_deref(), Some("Hall/close"));
        let saved = tempfile::tempdir().unwrap();
        let path = saved.path().join("film.scraft");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        e.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        step(&mut e, t, d.path(), 1);
        assert_eq!(playing(&e).as_deref(), Some("Hall/far"));
    }

    #[test]
    fn a_folder_that_is_missing_or_holds_no_audio_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let (mut e, t) = reverb();
        let mut refused = |p: Value| e.execute("mix.impulse_step", &p).unwrap_err().to_string();
        let folder = d.path().to_string_lossy();
        assert!(refused(json!({"track": t, "slot": 0, "folder": folder})).contains("no audio files"));
        assert!(refused(json!({"track": t, "slot": 0, "folder": d.path().join("gone").to_string_lossy()})).contains("no such folder"));
        assert!(refused(json!({"track": t, "slot": 0, "folder": folder, "by": 0})).contains("`by`"));
        assert!(refused(json!({"track": t, "slot": 1, "folder": folder})).contains("empty slot"));
    }
}
