//! Metadata tags on exported files: ID3v2 for MP3 (text, comment, link, cover, chapters).

use super::{CommandSpec, always, bad, bool_or, position_param, str_param};
use crate::{Engine, EngineError, Result, cmd};
use craft_audio::id3::{Frame, Tag, Version};
use serde_json::{Value, json};
use soundcraft_model::MarkerKind;
use soundcraft_time::Samples;
use std::path::Path;

const CMD: &str = "file.tag_mp3";
/// Largest MP3 accepted: over three hours at 320 kbit/s. It is held in memory while it is written.
const MAX_FILE: u64 = 512 << 20;
/// Largest cover or chapter image embedded.
const MAX_IMAGE: u64 = 16 << 20;
/// Longest accepted text value, in bytes.
const MAX_TEXT: usize = 64 * 1024;
/// Most chapters in one table of contents (the ID3 entry count is one byte).
const MAX_CHAPTERS: usize = 255;
/// The ID3 picture type of the front cover, and of a picture that is nothing in particular.
const FRONT_COVER: u8 = 3;
const OTHER_PICTURE: u8 = 0;

/// Parameters that set one text frame each.
const TEXTS: [(&str, &[u8; 4]); 9] = [
    ("title", b"TIT2"),
    ("artist", b"TPE1"),
    ("album", b"TALB"),
    ("album_artist", b"TPE2"),
    ("genre", b"TCON"),
    ("date", b"TDRC"),
    ("track", b"TRCK"),
    ("disc", b"TPOS"),
    ("language", b"TLAN"),
];

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        noundo "file.tag_mp3",
        "Tag MP3...",
        ["File"],
        None,
        "{path, out?: path (default: change `path` itself), replace?: false (write over an existing `out`), title?, artist?, album?, album_artist?, genre?, date?: YYYY, YYYY-MM-DD or YYYY-MM-DDTHH:MM, track?, disc?, language?: three letters such as eng, comment?, url?, cover?: path of a JPEG or PNG image, chapters?: [{start: seconds, end?: seconds, title?, url?, image?: path}] | 'markers' (the session's), offset?: session position of the start of the file, only with 'markers', clear?: false (drop the whole old tag first)} — sets the given fields of the file's ID3v2 tag and keeps the rest; '' takes a field out and [] the chapters. A chapter without an `end` lasts until the next one, the last until the end of the file. At most 255 chapters, 16 MiB per image, 512 MiB per file. Returns {path, version, frames, chapters, discarded, bytes}",
        always,
        tag_mp3
    )]
}

/// A chapter in milliseconds from the start of the file.
struct Chapter {
    start_ms: u32,
    end_ms: Option<u32>,
    title: String,
    url: String,
    image: String,
}

/// The text of `key`; `None` when it isn't given. Numbers do for a track or a year.
fn text(p: &Value, key: &str) -> Result<Option<String>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.len() <= MAX_TEXT => Ok(Some(s.clone())),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(_) => Err(bad(CMD, format!("`{key}` must be a string of at most {MAX_TEXT} bytes"))),
    }
}

/// The file at `path`, refused when it holds more than `limit` bytes.
fn read_at_most(path: &str, limit: u64) -> Result<Vec<u8>> {
    let bytes = crate::io::read_file_capped(path, limit)?;
    if bytes.len() as u64 > limit {
        return Err(bad(CMD, format!("{path} is too large (at most {limit} bytes)")));
    }
    Ok(bytes)
}

/// The image at `path` as a frame. No more is read than still fits in `tag`, so many images can't
/// fill the memory before the tag is found to be too large.
fn picture(tag: &Tag, path: &str, kind: u8) -> Result<Frame> {
    let data = read_at_most(path, MAX_IMAGE.min(tag.room() as u64))?;
    let mime = if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else {
        return Err(bad(CMD, format!("{path} is not a JPEG or PNG image")));
    };
    Ok(Frame::Picture { mime: mime.into(), kind, description: String::new(), data })
}

fn tag_error(err: craft_audio::AudioError) -> EngineError {
    bad(CMD, err.to_string())
}

/// Milliseconds from seconds; `None` for what a chapter time can't be.
fn ms(seconds: f64) -> Option<u32> {
    let ms = (seconds * 1000.0).round();
    // (u32::MAX itself would read as "no time")
    (ms >= 0.0 && ms < f64::from(u32::MAX)).then_some(ms as u32)
}

/// The chapters to write, by start time; `None` when the call doesn't name any.
fn chapters_param(e: &Engine, p: &Value) -> Result<Option<Vec<Chapter>>> {
    let chapters = p.get("chapters").filter(|c| !c.is_null());
    let from_markers = chapters.and_then(Value::as_str) == Some("markers");
    if !from_markers && p.get("offset").is_some_and(|o| !o.is_null()) {
        return Err(bad(CMD, "`offset` goes with `chapters: \"markers\"`; the times in a list already count from the start of the file"));
    }
    let mut out = match chapters {
        None => return Ok(None),
        Some(_) if from_markers => marker_chapters(e, p)?,
        Some(Value::Array(items)) => {
            // Before they are gone through: a list this long is refused anyway.
            refuse_too_many(items.len())?;
            items.iter().map(listed_chapter).collect::<Result<_>>()?
        }
        Some(_) => return Err(bad(CMD, "`chapters` must be an array or \"markers\"")),
    };
    refuse_too_many(out.len())?;
    out.sort_by_key(|c| c.start_ms);
    Ok(Some(out))
}

fn refuse_too_many(chapters: usize) -> Result<()> {
    if chapters > MAX_CHAPTERS { Err(bad(CMD, format!("{chapters} chapters: an MP3 holds at most {MAX_CHAPTERS}"))) } else { Ok(()) }
}

/// The session's markers from `offset` on. A marker with a range ends where its range does.
fn marker_chapters(e: &Engine, p: &Value) -> Result<Vec<Chapter>> {
    let offset = position_param(e, CMD, p, "offset")?.unwrap_or(0);
    let s = e.session();
    let time = |t: Samples| ms(s.sample_rate.seconds(t.saturating_sub(offset))).ok_or_else(|| bad(CMD, "a marker is too late for a chapter"));
    s.markers
        .iter()
        .filter(|m| m.kind != MarkerKind::None && m.start >= offset)
        .map(|m| {
            let end_ms = if m.kind == MarkerKind::Selection && m.end > m.start { Some(time(m.end)?) } else { None };
            Ok(Chapter { start_ms: time(m.start)?, end_ms, title: m.name.clone(), url: String::new(), image: String::new() })
        })
        .collect()
}

fn listed_chapter(c: &Value) -> Result<Chapter> {
    let time = |key: &str| match c.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            v.as_f64().and_then(ms).map(Some).ok_or_else(|| bad(CMD, format!("a chapter's `{key}` must be seconds from the start of the file")))
        }
    };
    let start_ms = time("start")?.ok_or_else(|| bad(CMD, "each chapter needs a `start` in seconds"))?;
    let end_ms = time("end")?;
    if end_ms.is_some_and(|end| end < start_ms) {
        return Err(bad(CMD, "a chapter's `end` is before its `start`"));
    }
    Ok(Chapter {
        start_ms,
        end_ms,
        title: text(c, "title")?.unwrap_or_default(),
        url: text(c, "url")?.unwrap_or_default(),
        image: text(c, "image")?.unwrap_or_default(),
    })
}

/// Sets `frame`, or with `present` false takes out the one it would replace.
fn change(tag: &mut Tag, frame: &Frame, present: bool) -> Result<()> {
    if present { tag.set(frame) } else { tag.remove_counterpart(frame) }.map_err(tag_error)
}

fn set_fields(tag: &mut Tag, p: &Value) -> Result<()> {
    for (key, id) in TEXTS {
        if let Some(text) = text(p, key)? {
            let present = !text.is_empty();
            change(tag, &Frame::Text { id: *id, text }, present)?;
        }
    }
    if let Some(text) = text(p, "comment")? {
        let present = !text.is_empty();
        change(tag, &Frame::Comment { language: *b"und", description: String::new(), text }, present)?;
    }
    if let Some(url) = text(p, "url")? {
        let present = !url.is_empty();
        change(tag, &Frame::UserUrl { description: String::new(), url }, present)?;
    }
    if let Some(cover) = text(p, "cover")? {
        // The old cover goes first, to make room for the new one.
        let none = Frame::Picture { mime: String::new(), kind: FRONT_COVER, description: String::new(), data: Vec::new() };
        change(tag, &none, false)?;
        if !cover.is_empty() {
            let cover = picture(tag, &cover, FRONT_COVER)?;
            change(tag, &cover, true)?;
        }
    }
    Ok(())
}

/// Puts `chapters` in place of the ones in the tag. `duration_ms` is where the last one ends.
fn set_chapters(tag: &mut Tag, chapters: &[Chapter], duration_ms: Option<u32>) -> Result<()> {
    tag.remove(b"CTOC");
    tag.remove(b"CHAP");
    if chapters.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = (0..chapters.len()).map(|i| format!("chp{i}")).collect();
    let list = Frame::TableOfContents { element_id: "toc".into(), top_level: true, ordered: true, children: ids.clone(), frames: Vec::new() };
    change(tag, &list, true)?;
    let nexts = chapters.iter().skip(1).map(|c| Some(c.start_ms)).chain([duration_ms]);
    for ((c, element_id), next) in chapters.iter().zip(ids).zip(nexts) {
        let mut frames = vec![Frame::Text { id: *b"TIT2", text: c.title.clone() }];
        if !c.url.is_empty() {
            frames.push(Frame::UserUrl { description: String::new(), url: c.url.clone() });
        }
        if !c.image.is_empty() {
            frames.push(picture(tag, &c.image, OTHER_PICTURE)?);
        }
        let end_ms = c.end_ms.or(next).unwrap_or(c.start_ms).max(c.start_ms);
        change(tag, &Frame::Chapter { element_id, start_ms: c.start_ms, end_ms, frames }, true)?;
    }
    Ok(())
}

/// Whether `audio`, what follows the tag, can be an MP3: an MPEG audio frame of any layer, or
/// another tag, after any padding. A tag in front of a WAV or an M4A would break the file.
fn is_mpeg_audio(audio: &[u8]) -> bool {
    let start = audio.iter().position(|&b| b != 0).unwrap_or(audio.len());
    match audio.get(start..) {
        Some([0xFF, b, ..]) => b & 0xE0 == 0xE0 && b & 0x06 != 0,
        Some(rest) => rest.starts_with(b"ID3"),
        None => false,
    }
}

/// Where the changed file goes: over `path`, or to `out`, which needs `replace: true` to exist.
fn destination(e: &Engine, p: &Value, path: &str) -> Result<String> {
    // Before either path is looked up: a refused one must not be, not even to see what is there.
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let out = str_param(p, "out");
    crate::file_access::check_write(out.unwrap_or(path)).map_err(EngineError::Io)?;
    let out = out.filter(|out| !crate::io::same_path(Path::new(out), Path::new(path)));
    if let Some(out) = out {
        super::file::refuse_replacing(e, CMD, Path::new(out), p)?;
    }
    let out = out.unwrap_or(path);
    if crate::io::session_uses(e, Path::new(out)) {
        return Err(bad(CMD, format!("{out} is in use by the open session: pass another `out`")));
    }
    Ok(out.to_string())
}

fn tag_mp3(e: &mut Engine, p: &Value) -> Result<Value> {
    let path = str_param(p, "path").ok_or_else(|| bad(CMD, "`path` required"))?.to_string();
    let clear = bool_or(p, "clear", false);
    // Every parameter is checked before the file is read, so a bad request costs nothing.
    let chapters = chapters_param(e, p)?;
    let named = TEXTS.iter().map(|(key, _)| *key).chain(["comment", "url", "cover"]);
    let mut fields = 0usize;
    for key in named {
        fields += usize::from(text(p, key)?.is_some());
    }
    if fields == 0 && chapters.is_none() && !clear {
        return Err(bad(CMD, "nothing to change: give a field, `chapters` or `clear: true`"));
    }
    let out = destination(e, p, &path)?;

    // Tagging that stopped partway, as when the app quit mid-write, left the old file beside it.
    crate::io::recover_interrupted_save(&path)?;
    let mut file = read_at_most(&path, MAX_FILE)?;
    let (mut tag, tag_len) = match Tag::read(&file) {
        Ok(found) => found.unwrap_or((Tag::new(Version::V2_4), 0)),
        Err(err) => return Err(bad(CMD, format!("{path}: {err}; its tag can't be changed without losing part of it"))),
    };
    let audio = file.get(tag_len..).unwrap_or_default();
    if !is_mpeg_audio(audio) {
        return Err(bad(CMD, format!("{path} is not an MP3 file")));
    }
    if clear {
        tag = Tag::new(tag.version());
    }
    set_fields(&mut tag, p)?;
    if let Some(chapters) = &chapters {
        let open_ended = chapters.last().is_some_and(|c| c.end_ms.is_none());
        let duration_ms = open_ended.then(|| craft_audio::probe(audio, Some("mp3")).ok().and_then(|i| ms(i.duration_secs()))).flatten();
        set_chapters(&mut tag, chapters, duration_ms)?;
    }
    // The audio is moved over, not copied, so the file is in memory once.
    file.splice(..tag_len, tag.encode());
    crate::io::write_file_replacing(&out, &file)?;
    let version = match tag.version() {
        Version::V2_3 => "2.3",
        Version::V2_4 => "2.4",
    };
    let ids: Vec<String> = tag.ids().collect();
    let chapters = ids.iter().filter(|id| *id == "CHAP").count();
    Ok(json!({"path": out, "version": version, "frames": ids, "chapters": chapters, "discarded": tag.discarded(), "bytes": file.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::demo_engine;
    use std::path::PathBuf;

    const AUDIO: &[u8] = b"\xff\xfb\x90\x00not really mpeg";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake";

    /// A folder with `ep.mp3` and `cover.png` in it.
    fn episode() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (mp3, cover) = (dir.path().join("ep.mp3"), dir.path().join("cover.png"));
        std::fs::write(&mp3, AUDIO).unwrap();
        std::fs::write(&cover, PNG).unwrap();
        (dir, mp3, cover)
    }

    /// The tag of the file at `path`, whose audio must be as it was.
    fn tag_of(path: &Path) -> Tag {
        let bytes = std::fs::read(path).unwrap();
        let (tag, len) = Tag::read(&bytes).unwrap().unwrap();
        assert_eq!(&bytes[len..], AUDIO);
        tag
    }

    /// Name, start and end of each chapter, in milliseconds.
    fn chapters_of(path: &Path) -> Vec<(String, f64, f64)> {
        craft_audio::tags::read(&std::fs::read(path).unwrap()).markers.into_iter().map(|m| (m.name, m.start, m.start + m.duration)).collect()
    }

    #[test]
    fn tags_text_cover_and_chapters_and_keeps_audio() {
        let (_dir, mp3, cover) = episode();
        let p = json!({
            "path": mp3, "title": "Episode 1", "artist": "Host", "track": 1, "cover": cover,
            "chapters": [{"start": 61.5, "end": 70, "title": "Topic", "url": "https://example.org", "image": cover}, {"start": 0, "title": "Intro"}]
        });
        let r = demo_engine().execute(CMD, &p).unwrap();
        assert_eq!((r["chapters"].as_u64(), r["version"].as_str()), (Some(2), Some("2.4")));
        let tag = tag_of(&mp3);
        assert_eq!(tag.ids().collect::<Vec<_>>(), ["TIT2", "TPE1", "TRCK", "APIC", "CTOC", "CHAP", "CHAP"]);
        assert_eq!(tag.text(b"TRCK").as_deref(), Some("1"));
        // Sorted, and the first one ends where the second starts.
        assert_eq!(chapters_of(&mp3), [("Intro".into(), 0.0, 61_500.0), ("Topic".into(), 61_500.0, 70_000.0)]);
    }

    #[test]
    fn a_call_changes_only_what_it_names() {
        let (_dir, mp3, cover) = episode();
        let mut e = demo_engine();
        e.execute(CMD, &json!({"path": mp3, "title": "Episode 1", "artist": "Host", "cover": cover})).unwrap();
        e.execute(CMD, &json!({"path": mp3, "chapters": [{"start": 0, "title": "Intro"}]})).unwrap();
        assert_eq!(tag_of(&mp3).ids().collect::<Vec<_>>(), ["TIT2", "TPE1", "APIC", "CTOC", "CHAP"]);
        e.execute(CMD, &json!({"path": mp3, "title": "Episode 2", "artist": "", "cover": "", "chapters": []})).unwrap();
        let tag = tag_of(&mp3);
        assert_eq!((tag.ids().collect::<Vec<_>>(), tag.text(b"TIT2").as_deref()), (vec!["TIT2".to_string()], Some("Episode 2")));
        e.execute(CMD, &json!({"path": mp3, "clear": true, "album": "Season 1"})).unwrap();
        assert_eq!(tag_of(&mp3).ids().collect::<Vec<_>>(), ["TALB"]);
        e.execute(CMD, &json!({"path": mp3, "clear": true})).unwrap();
        assert_eq!(std::fs::read(&mp3).unwrap(), AUDIO);
    }

    #[test]
    fn session_markers_become_chapters_counted_from_the_offset() {
        let (dir, mp3, _) = episode();
        let out = dir.path().join("tagged.mp3");
        let mut e = Engine::default();
        let rate = e.session().sample_rate.samples(1.0);
        for (name, at) in [("Before", 1), ("Second", 14), ("First", 10)] {
            e.execute("markers.add", &json!({"name": name, "at": at * rate})).unwrap();
        }
        e.execute(CMD, &json!({"path": mp3, "out": out, "chapters": "markers", "offset": 10 * rate})).unwrap();
        // The length of this file can't be read, so the last chapter has none.
        assert_eq!(chapters_of(&out), [("First".into(), 0.0, 4000.0), ("Second".into(), 4000.0, 4000.0)]);
        assert_eq!(std::fs::read(&mp3).unwrap(), AUDIO, "`out` leaves the source alone");
    }

    #[test]
    fn bad_input_is_an_error_and_leaves_every_file_alone() {
        let (dir, mp3, cover) = episode();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let text = file("cover.txt", b"hello");
        let wav = file("a.wav", b"RIFF\x24\0\0\0WAVEfmt ");
        let aac = file("a.aac", b"\xff\xf1\x50\x80");
        let cut = file("cut.mp3", b"ID3\x04\0\0\0\0\x7f\x7fTIT2");
        // The name an earlier version wrote its temporary file to.
        let sidecar = file("ep.mp3.tagging", b"mine");
        let many: Vec<_> = (0..256).map(|i| json!({"start": i})).collect();
        let mut e = demo_engine();
        let before = |dir: &Path| {
            let mut all: Vec<_> =
                std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).map(|f| (f.clone(), std::fs::read(f).unwrap())).collect();
            all.sort();
            all
        };
        let was = before(dir.path());
        for p in [
            json!({"path": mp3}),
            json!({"path": mp3, "cover": text}),
            json!({"path": mp3, "language": ["eng"]}),
            json!({"path": mp3, "chapters": [{"title": "no start"}]}),
            json!({"path": mp3, "chapters": [{"start": -1}]}),
            json!({"path": mp3, "chapters": [{"start": 5, "end": 4}]}),
            json!({"path": mp3, "chapters": [{"start": 5}], "offset": 1}),
            json!({"path": mp3, "chapters": many}),
            json!({"path": mp3, "title": "T", "out": cover}),
            json!({"path": wav, "title": "T"}),
            json!({"path": aac, "title": "T"}),
            json!({"path": cut, "title": "T"}),
            json!({"path": dir.path().join("missing.mp3"), "title": "T"}),
        ] {
            assert!(e.execute(CMD, &p).is_err(), "{p}");
            assert_eq!(before(dir.path()), was, "{p}");
        }
        e.execute(CMD, &json!({"path": mp3, "title": "T", "out": cover, "replace": true})).unwrap();
        assert_eq!(tag_of(&cover).text(b"TIT2").as_deref(), Some("T"));
        assert_eq!(std::fs::read(sidecar).unwrap(), b"mine");
    }
}
