//! Map a seekable AAF preview onto editable SoundCraft tracks. Selected tracks share complete decoded sources
//! and each edit retains its original source offset. The caller commits the completely built session in one undo step.
use super::{bad, selection};
mod level;
use crate::Result;
use craft_aaf::{
    aaf::preview::{Pcm, Preview},
    model::{CClip, CItem, CKind, CMarker, CTrack, CTransition, Composition, Document, Gain, ticks_to_units},
    time::Tick,
};
use level::{Kept, Level, Levels};
use serde_json::{Value, json};
use soundcraft_interchange::{HandleReport, Imported, Rational, Report, aaf::mob_urn_from_hex};
use soundcraft_model::{
    ChannelFormat, Clip, ClipId, Fade, FadeShape, FileFormat, MAX_COMMENT_CHARS, MAX_NAME_CHARS, MarkerId, MarkerKind, MemoryLocation, Session,
    Source, SourceAudio, SourceId, Track, TrackId, TrackKind,
};
use soundcraft_time::{FrameRate, MAX_POSITION, SampleRate, TimeFormat};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// The largest OMF file read: the reader takes the whole file in memory and the embedded audio is
/// copied out of it once more.
const MAX_OMF_BYTES: u64 = 1 << 30;

/// The most embedded audio the shared OMF reader returns for one source. It leaves a larger one
/// out of the document without a warning (storytold/craft-libs#7189), so the import names it.
const MAX_OMF_SOURCE_BYTES: u64 = 16 << 20;

/// Where the embedded audio comes from: an AAF read by seeking, or an OMF read whole.
enum Media {
    Aaf(Box<Preview>),
    Omf { doc: Document, file_bytes: u64 },
}

/// Whether the file is an OMF: it ends with a Bento container label, and does not start as the
/// compound file an AAF is, whose last bytes can be anything.
fn is_omf(mut f: impl std::io::Read + std::io::Seek, len: u64) -> Result<bool> {
    use std::io::{Read, SeekFrom};
    let mut part = |at: u64, count: u64| {
        let mut bytes = Vec::with_capacity(count as usize);
        f.seek(SeekFrom::Start(at)).and_then(|_| f.by_ref().take(count).read_to_end(&mut bytes)).map(|_| bytes).map_err(|e| bad(e.to_string()))
    };
    let tail = len.min(64);
    let compound = part(0, 8)? == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let omf = !compound && craft_aaf::omf::bento::sniff(&part(len - tail, tail)?);
    part(0, 0)?;
    Ok(omf)
}

/// Gives each composition an id to be chosen by when there are several: the OMF reader leaves
/// their MobIDs out.
fn number_compositions(doc: &mut Document) {
    if doc.compositions.len() > 1 {
        for (i, c) in doc.compositions.iter_mut().enumerate() {
            c.aaf_mob_id = Some(format!("omf-composition-{}", i + 1));
        }
    }
}

/// Notes fades an OMF's clips carry themselves (OMF 2.1 `FadeInLength`, `FadeOutLength` and the composition's default):
/// the shared reader reads only transitions between clips, and says nothing about these.
fn note_clip_fades(bytes: &[u8], report: &mut craft_aaf::Report) {
    const FADES: [&str; 3] = ["OMFI:SCLP:FadeInLength", "OMFI:SCLP:FadeOutLength", "OMFI:CMOB:DefFadeLength"];
    let Ok(file) = craft_aaf::omf::bento::Container::open(bytes) else { return };
    let set = |object: u32, name: &str| file.get(object, name).is_some_and(|v| v.iter().any(|b| *b != 0));
    if file.object_ids().any(|object| FADES.iter().any(|name| set(object, name))) {
        report.warn("clip fades were not imported");
    }
}

impl Media {
    fn omf(file: impl std::io::Read, len: u64, report: &mut craft_aaf::Report) -> Result<Self> {
        use std::io::Read;
        if len > MAX_OMF_BYTES {
            return Err(bad(format!("OMF files larger than {} MiB cannot be imported", MAX_OMF_BYTES >> 20)));
        }
        let mut bytes = Vec::with_capacity(len as usize);
        file.take(len + 1).read_to_end(&mut bytes).map_err(|e| bad(e.to_string()))?;
        if bytes.len() as u64 != len {
            return Err(bad("the OMF file changed while it was read; analyze it again"));
        }
        let mut doc = craft_aaf::omf::read(&bytes, report).map_err(|e| bad(format!("not a readable OMF file: {e}")))?;
        number_compositions(&mut doc);
        note_clip_fades(&bytes, report);
        Ok(Media::Omf { doc, file_bytes: len })
    }

    fn document(&self) -> &Document {
        match self {
            Media::Aaf(p) => p.document(),
            Media::Omf { doc, .. } => doc,
        }
    }

    fn is_embedded(&self, source: usize) -> bool {
        match self {
            Media::Aaf(p) => p.is_embedded(source),
            Media::Omf { doc, .. } => doc.sources.get(source).is_some_and(|s| s.embedded.is_some()),
        }
    }

    /// The OMF reader converts embedded WAVE and AIFF audio to little-endian PCM. 8-bit audio is
    /// refused: its import was never checked against a real file.
    fn pcm(&self, source: usize) -> Option<Pcm> {
        match self {
            Media::Aaf(p) => p.pcm(source),
            Media::Omf { doc, .. } => {
                let s = doc.sources.get(source)?;
                let data = s.embedded.as_ref()?;
                let block_align = u16::try_from(s.file_channels.checked_mul(u32::from(s.bits / 8))?).ok()?;
                (matches!(s.bits, 16 | 24 | 32) && block_align > 0).then(|| Pcm { frames: data.len() as u64 / u64::from(block_align), block_align })
            }
        }
    }

    fn copy_pcm(&self, source: usize, first: u64, frames: u64, sink: &mut Vec<u8>) -> Result<()> {
        match self {
            Media::Aaf(p) => p.copy_pcm(source, first, frames, sink).map_err(|e| bad(e.to_string())),
            Media::Omf { doc, .. } => {
                let pcm = self.pcm(source).ok_or_else(|| bad("unsupported embedded PCM layout"))?;
                let data = doc.sources[source].embedded.as_deref().unwrap_or_default();
                let block = u64::from(pcm.block_align);
                let range = first
                    .checked_add(frames)
                    .filter(|end| *end <= pcm.frames)
                    .map(|end| (first * block) as usize..(end * block) as usize)
                    .ok_or_else(|| bad("frame interval outside embedded PCM"))?;
                sink.extend_from_slice(&data[range]);
                Ok(())
            }
        }
    }

    /// Why a source has no audio the import can read ([`Media::pcm`] gave none), naming it.
    fn no_pcm(&self, source: usize) -> String {
        let s = &self.document().sources[source];
        let Media::Omf { file_bytes, .. } = self else { return format!("{} requires supported embedded PCM", s.name) };
        if s.embedded.is_some() {
            return format!("{} is {}-bit; only 16, 24 and 32-bit embedded OMF audio can be imported", s.name, s.bits);
        }
        // The size its descriptor gives it. Only a file at least that large can hold it, so a
        // small OMF beside its media files is not taken for one with large embedded audio.
        let frames = u64::try_from(samples(s.length, s.sample_rate)).unwrap_or(0);
        let bytes = frames.saturating_mul(u64::from(s.file_channels)).saturating_mul(u64::from(s.bits / 8));
        // A few bytes of header count against the reader's limit too.
        if bytes.saturating_add(4096) > MAX_OMF_SOURCE_BYTES && *file_bytes >= bytes {
            // A file can name the original media beside audio it embeds, so then it may be either.
            let external = if s.path.is_some() { "uses an external media file, or " } else { "" };
            return format!(
                "{} {external}has more than {} MiB of embedded audio, which the OMF reader cannot read yet; use an AAF, or an OMF with shorter embedded media",
                s.name,
                MAX_OMF_SOURCE_BYTES >> 20
            );
        }
        match &s.path {
            Some(_) => format!("{} uses an external media file; only OMF files with embedded media can be imported", s.name),
            None => format!("{} has no embedded audio that can be read; only OMF files with embedded media can be imported", s.name),
        }
    }

    /// The curve of a transition's fades, from the name the Craft apps keep beside the plain
    /// dissolve ([`fade_shape`]).
    fn fade_shape(&self, effect: &str) -> FadeShape {
        fade_shape(effect)
    }
}

struct Opened {
    preview: Media,
    token: Value,
    warnings: Vec<String>,
    /// The file's size and modification time when it was opened, with a handle to check them again.
    stamp: crate::io::AafStamp,
}

fn open(path: &str, media_dir: &str) -> Result<Option<Opened>> {
    let (file, path) = crate::io::open_aaf(path, media_dir)?;
    let stamp = crate::io::AafStamp::new(&file)?;
    let mut report = craft_aaf::Report::default();
    let preview = if is_omf(&file, stamp.bytes)? {
        Media::omf(file, stamp.bytes, &mut report)?
    } else {
        match Preview::open(file, &Default::default(), &mut report) {
            Ok(reader) => Media::Aaf(Box::new(reader)),
            Err(_) if stamp.bytes <= 512 << 20 => return Ok(None), // Preserve the external reader's diagnostics.
            Err(e) => return Err(bad(e.to_string())),
        }
    };
    if matches!(preview, Media::Aaf(_)) && !(0..preview.document().sources.len()).any(|i| preview.is_embedded(i)) {
        return Ok(None);
    }
    // The reader reports what it skips over the whole file, not only the chosen composition's tracks.
    let warnings: Vec<_> = report.entries.into_iter().map(|e| format!("{} ({} occurrences in the whole file)", e.message, e.count)).collect();
    // The token carries the checked path, as given and made absolute, as JSON text, so it must be UTF-8.
    let path =
        path.to_str().ok_or_else(|| bad("The AAF file's location contains characters that are not valid UTF-8; move or rename it and try again"))?;
    let token = json!({"path":path,"bytes":stamp.bytes,"modified_ns":stamp.modified_ns});
    Ok(Some(Opened { preview, warnings, token, stamp }))
}

/// Notes what the import approximates on these sound tracks, only when they have it: transitions
/// that name no other curve become equal-power fades, and of several gain lines on one edit only
/// the outermost is kept. Pan and plugins are effects, which the reader already reports.
fn approximations<'a>(media: &Media, tracks: impl IntoIterator<Item = &'a CTrack>, warnings: &mut Vec<String>) {
    let (mut transitions, mut lines, mut cuts, mut covered) = (0usize, 0usize, 0usize, 0usize);
    for track in tracks {
        let hard = hard_cuts(&track.items);
        cuts += hard.len();
        for (i, item) in track.items.iter().enumerate() {
            let (head, tail) = cut_from(&track.items, &hard, i);
            covered += usize::from(matches!(item, CItem::Clip(c) if c.len.0 > 0 && head.checked_add(tail) == Some(c.len.0)));
            match item {
                CItem::Transition(t) if !hard.contains(&i) && media.fade_shape(&t.effect) == FadeShape::EqualPower => transitions += 1,
                CItem::Clip(c) if several_lines(media.document(), c) => lines += 1,
                _ => {}
            }
        }
    }
    if cuts > 0 {
        warnings.push(format!("Fades that don't fit in their clip beside its other fade become hard cuts ({cuts} occurrences)"));
    }
    if covered > 0 {
        warnings.push(format!("Clips that lie wholly under two such fades are left out ({covered} occurrences)"));
    }
    if transitions > 0 {
        warnings.push(format!("Sound transitions become equal-power fades ({transitions} occurrences)"));
    }
    if lines > 0 {
        warnings.push(format!("Clip gain lines inside a nested clip that has its own gain line are bypassed ({lines} occurrences)"));
    }
}

/// The fade curve a transition names. AAF has one audio dissolve and says nothing of its curve; the
/// Craft apps add the name to it. Without one, or with any but the two that are certainly the session's
/// linear curve, the fade is equal power. (`exponential_fade` doesn't say which exponential.)
fn fade_shape(effect: &str) -> FadeShape {
    if matches!(effect, "linear" | "constant_gain") { FadeShape::Linear } else { FadeShape::EqualPower }
}

/// The composition's markers as memory locations, in its own time. An editor writes a point as an
/// event of no length or one frame; a longer one is a stored selection. The reader doesn't give the
/// marker track's own rate, so the frame is the composition's, or the slowest there is when its rate
/// is an audio clock.
fn markers(c: &Composition) -> Vec<MemoryLocation> {
    let picture = c.rate.num > 0 && c.rate.den > 0 && c.rate.num / c.rate.den < 1000;
    let frame = if picture { Tick::from_units(c.rate.den, c.rate.num) } else { Tick::from_units(1001, 24_000) }.0;
    let text = |s: &str, most: usize| s.chars().take(most).collect::<String>();
    let markers = c.markers.iter().enumerate().map(|(i, m)| {
        let start = samples(m.start, c.sample_rate);
        // The reader rounds a frame to ticks, so allow for that.
        let point = m.duration.0 <= frame.saturating_add(1);
        // A note with no name of its own arrives as the name, however long.
        let note = if m.comment.is_empty() && m.name.chars().nth(MAX_NAME_CHARS).is_some() { &m.name } else { &m.comment };
        MemoryLocation {
            id: MarkerId(0),
            number: 0,
            name: if m.name.trim().is_empty() { format!("Marker {}", i + 1) } else { text(&m.name, MAX_NAME_CHARS) },
            kind: if point { MarkerKind::Marker } else { MarkerKind::Selection },
            start,
            end: if point { start } else { samples(Tick(m.start.0.saturating_add(m.duration.0)), c.sample_rate).max(start) },
            comments: text(note, MAX_COMMENT_CHARS),
            color: None,
            ruler: 1,
            track: None,
        }
    });
    markers.collect()
}

/// Notes what the composition holds that no import carries over: its picture tracks and, when its
/// markers are wanted, their colors and any text past the session's limits. The counts are the
/// reader's own.
fn omissions(c: &Composition, with_markers: bool, warnings: &mut Vec<String>) {
    let wanted = || c.markers.iter().filter(|_| with_markers);
    let colors = wanted().filter(|m| m.color.is_some()).count();
    if colors > 0 {
        warnings.push(format!("Marker colors are not imported ({colors} occurrences)"));
    }
    let over = |s: &str, most: usize| s.chars().nth(most).is_some();
    let long = |m: &&CMarker| {
        // A long name with no comment is kept whole as the comment.
        let name = if m.comment.is_empty() { MAX_COMMENT_CHARS } else { MAX_NAME_CHARS };
        over(&m.name, name) || over(&m.comment, MAX_COMMENT_CHARS)
    };
    let cut = wanted().filter(long).count();
    if cut > 0 {
        warnings.push(format!("Marker names or comments longer than the session allows were shortened ({cut} occurrences)"));
    }
    let pictures = c.tracks.iter().filter(|t| t.kind == CKind::Picture).count();
    if pictures > 0 {
        warnings.push(format!("Picture tracks are not imported ({pictures} occurrences)"));
    }
}

/// A sound track's name. The reader gives a slot without a name an empty one; like the external
/// reader, the import calls it `Audio N` after its track number, and says so.
fn track_name(t: &CTrack) -> String {
    if t.name.trim().is_empty() { format!("Audio {}", t.number) } else { t.name.clone() }
}

/// Notes each of these sound tracks that [`track_name`] names.
fn unnamed<'a>(tracks: impl IntoIterator<Item = &'a CTrack>, warnings: &mut Vec<String>) {
    for t in tracks.into_iter().filter(|t| t.name.trim().is_empty()) {
        warnings.push(format!("Unnamed AAF sound track {}: assigned {}", t.number, track_name(t)));
    }
}

/// Whether more than one of the clip and the nested clips it plays through has a gain line. Their
/// product is no line, so [`leaf`] keeps the first.
fn several_lines(doc: &Document, outer: &CClip) -> bool {
    let mut clip = outer;
    let mut found = false;
    for _ in 0..=16 {
        if matches!(clip.gain, Some(Gain::Varying { .. })) {
            if found {
                return true;
            }
            found = true;
        }
        let inner = doc.sources.get(clip.source).and_then(|s| s.nested).and_then(|n| doc.nested.get(n)).and_then(|nc| match nc.tracks.as_slice() {
            [track] => match track.items.as_slice() {
                [CItem::Clip(inner)] => Some(inner),
                _ => None,
            },
            _ => None,
        });
        let Some(inner) = inner else { return false };
        clip = inner;
    }
    false
}

fn composition<'a>(doc: &'a Document, id: Option<&str>) -> Result<&'a Composition> {
    if let [only] = doc.compositions.as_slice()
        && id.is_none()
    {
        return Ok(only);
    }
    // The MobID as craft-aaf gives it (hex) or as the external reader lists it (a SMPTE URN).
    let matches = |c: &Composition| c.aaf_mob_id.as_deref().is_some_and(|m| Some(m) == id || mob_urn_from_hex(m).as_deref() == id);
    if let Some(c) = doc.compositions.iter().find(|c| id.is_some() && matches(c)) {
        return Ok(c);
    }
    let choices: Vec<_> = doc.compositions.iter().filter_map(|c| Some((&c.name, c.aaf_mob_id.as_ref()?))).collect();
    Err(bad(format!("Choose exactly one composition by MobID: {choices:?}")))
}

/// Whether the composition's sound tracks use embedded essence, directly or through nested
/// compositions. One that uses only external files goes to the external reader, even when another
/// composition in the same file embeds its media.
/// Each nested composition is looked at once per depth: the reader shares a nested composition
/// among every clip that uses it, so walking every path could take exponential time.
fn uses_embedded(preview: &Media, c: &Composition) -> bool {
    type Seen = HashMap<(usize, u8), bool>;
    fn clip(preview: &Media, clip: &CClip, depth: u8, seen: &mut Seen) -> bool {
        preview.is_embedded(clip.source)
            || depth < 16 && preview.document().sources.get(clip.source).and_then(|s| s.nested).is_some_and(|n| nested(preview, n, depth, seen))
    }
    fn nested(preview: &Media, n: usize, depth: u8, seen: &mut Seen) -> bool {
        if let Some(&known) = seen.get(&(n, depth)) {
            return known;
        }
        seen.insert((n, depth), false);
        let found = preview.document().nested.get(n).is_some_and(|nc| {
            nc.tracks.iter().flat_map(|t| &t.items).any(|i| matches!(i, CItem::Clip(inner) if clip(preview, inner, depth + 1, seen)))
        });
        seen.insert((n, depth), found);
        found
    }
    let mut seen = Seen::new();
    c.tracks.iter().filter(|t| t.kind == CKind::Sound).flat_map(|t| &t.items).any(|i| matches!(i, CItem::Clip(cl) if clip(preview, cl, 0, &mut seen)))
}

fn session(c: &Composition, warnings: &mut Vec<String>) -> Result<Session> {
    let sr = SampleRate::new(c.sample_rate).map_err(|e| bad(e.to_string()))?;
    let mut s = Session::new(&c.name, sr);
    // With no picture or timecode slot the reader takes a sound slot's edit rate, the sample rate,
    // as the composition's. That is no frame clock: keep the session's default one, as the external
    // reader does for a composition without timecode.
    let audio_clock = c.start_tc == 0
        && !c.tracks.iter().any(|t| t.kind == CKind::Picture)
        && i128::from(c.rate.num) == i128::from(c.sample_rate) * i128::from(c.rate.den);
    if audio_clock {
        warnings.push(format!("No composition timecode: start=0, frame rate defaults to {}", s.frame_rate.label()));
        return Ok(s);
    }
    // A rate that is exactly a session rate stays as it is: the shared library's rounding knows no
    // 47.952 fps. OMF writes 29.97 fps as 2997/100 (OMF 2.1), so any other rate is rounded to the
    // standard rate a rate this close stands for.
    let exact = FrameRate::ALL.into_iter().any(|r| {
        let (n, d) = r.rational();
        i128::from(n) * i128::from(c.rate.den) == i128::from(d) * i128::from(c.rate.num)
    });
    let rate = if exact { c.rate } else { craft_aaf::time::FrameRate::from_f64(c.rate.as_f64()) };
    s.frame_rate = FrameRate::ALL
        .into_iter()
        .find(|r| {
            let (n, d) = r.rational();
            i128::from(n) * i128::from(rate.den) == i128::from(d) * i128::from(rate.num) && r.is_drop() == c.drop
        })
        .ok_or_else(|| bad("unsupported composition frame rate"))?;
    s.timecode_start = Rational(c.start_tc.checked_mul(rate.den).ok_or_else(|| bad("timecode overflow"))?, rate.num)
        .samples(c.sample_rate)
        .map_err(|e| bad(e.to_string()))?;
    Ok(s)
}

/// What [`analyze`] found.
pub(super) enum Analysis {
    /// The preview of a composition that uses embedded media.
    Embedded(Value),
    /// The external reader reads it: with this composition (a SMPTE URN, the form it matches) when
    /// one was chosen here, otherwise with the caller's.
    External(Option<String>),
}

pub(super) fn analyze(path: &str, dir: &str, id: Option<&str>) -> Result<Analysis> {
    // The external reader matches only the SMPTE URN form, so a hex MobID is converted here too.
    let Some(mut opened) = open(path, dir)? else { return Ok(Analysis::External(id.and_then(mob_urn_from_hex))) };
    let doc = opened.preview.document();
    let c = composition(doc, id)?;
    if !uses_embedded(&opened.preview, c) {
        if matches!(opened.preview, Media::Omf { .. }) {
            let clips = c.tracks.iter().filter(|t| t.kind == CKind::Sound).flat_map(|t| &t.items);
            let source = clips.filter_map(|i| if let CItem::Clip(cl) = i { leaf(doc, cl, c.sample_rate).ok() } else { None }).map(|l| l.index).next();
            return Err(bad(source.map_or_else(|| "this OMF composition has no sound clips to import".into(), |i| opened.preview.no_pcm(i))));
        }
        return Ok(Analysis::External(c.aaf_mob_id.as_deref().and_then(mob_urn_from_hex)));
    }
    let s = session(c, &mut opened.warnings)?;
    opened.token["composition"] = json!(c.aaf_mob_id);
    // The sources this composition's sound edits use, as the external preview counts them.
    let mut used = HashSet::new();
    let mut refused = Vec::new();
    let mut lines = LineNotes::default();
    let tracks: Vec<_> = c
        .tracks
        .iter()
        .filter(|t| t.kind == CKind::Sound)
        .enumerate()
        .map(|(index, t)| {
            let clips = t.items.iter().filter_map(|i| if let CItem::Clip(cl) = i { Some(cl) } else { None });
            let leaves: Vec<_> = clips.clone().filter_map(|cl| leaf(doc, cl, c.sample_rate).ok()).map(|l| l.index).collect();
            used.extend(leaves.iter().copied());
            let channels = leaves.iter().map(|&i| doc.sources[i].channels).max();
            // The checks the import makes, from the file's metadata: no audio is read here.
            let name = track_name(t);
            match check_track(&opened.preview, s.sample_rate.hz(), t) {
                Ok(checked) => {
                    lines.add(&checked);
                    json!({"index":index,"name":name,"channels":channels,"clips":clips.count(),"importable":true})
                }
                Err(e) => {
                    let problem = e.to_string();
                    refused.push(format!("Track {} ({name}) cannot be imported: {problem}", index + 1));
                    json!({"index":index,"name":name,"channels":channels,"clips":clips.count(),"importable":false,"problem":problem})
                }
            }
        })
        .collect();
    unnamed(c.tracks.iter().filter(|t| t.kind == CKind::Sound), &mut opened.warnings);
    opened.warnings.extend(refused);
    // With no rate tag and sound slots clocked at the picture rate, the reader assumes 48 kHz for
    // the composition. Audio all at one other rate then has every track refused for its rate.
    let mut rates = used.iter().map(|&i| doc.sources[i].sample_rate);
    if let Some(rate) = rates.next()
        && rate != c.sample_rate
        && rates.all(|r| r == rate)
    {
        opened.warnings.push(format!(
            "The composition's sample rate reads as {} Hz but its audio is {rate} Hz; the file may not state the composition's rate",
            c.sample_rate
        ));
    }
    approximations(&opened.preview, c.tracks.iter().filter(|t| t.kind == CKind::Sound), &mut opened.warnings);
    lines.warn(&mut opened.warnings);
    omissions(c, true, &mut opened.warnings);
    let format = if matches!(opened.preview, Media::Omf { .. }) { "omf" } else { "aaf" };
    Ok(Analysis::Embedded(
        json!({"plan":{"embedded_aaf":opened.token},"format":format,"name":s.name,"sample_rate":c.sample_rate,"frame_rate":s.frame_rate.label(),"timecode_start":s.timecode_start,
        "start_timecode":s.format_position(0,TimeFormat::Timecode),"tracks":tracks,"sources":used.len(),"markers":c.markers.len(),"warnings":opened.warnings}),
    ))
}

/// Counts the gain lines that don't come in whole.
#[derive(Default)]
struct LineNotes {
    coarse: usize,
    bypassed: usize,
}
impl LineNotes {
    fn add(&mut self, track: &CheckedTrack) {
        self.coarse += track.edits.iter().filter(|e| e.level.kept == Kept::Coarse).count();
        self.bypassed += track.edits.iter().filter(|e| e.level.kept == Kept::Bypassed).count();
    }
    fn warn(&self, warnings: &mut Vec<String>) {
        if self.coarse > 0 {
            warnings.push(format!("Very detailed clip gain lines are simplified, to within {} dB ({} occurrences)", level::COARSE_DB, self.coarse));
        }
        if self.bypassed > 0 {
            warnings.push(format!("Clip gain lines with an invalid gain or too many points are bypassed ({} occurrences)", self.bypassed));
        }
    }
}

/// The transitions that don't fit in a clip, or not beside its other one, by their place in a track's items. A
/// clip's two fades can't overlap in the session, so the later one becomes a cut at its cut point.
fn hard_cuts(items: &[CItem]) -> HashSet<usize> {
    let mut hard = HashSet::new();
    let transition = |i: Option<usize>| match i.and_then(|i| items.get(i)) {
        Some(CItem::Transition(t)) => Some(t),
        _ => None,
    };
    for i in 0..items.len() {
        let Some(t) = transition(Some(i)) else { continue };
        let before = i.checked_sub(2);
        // What the fade before takes of the clip between them, and the least that the one after takes of the next.
        let taken = transition(before).map_or(0, |b| if before.is_some_and(|b| hard.contains(&b)) { trims(b).1 } else { b.len.0 });
        let left = transition(i.checked_add(2)).map_or(0, |after| trims(after).0);
        let room = |at: Option<usize>, taken: i64| match at.and_then(|at| items.get(at)) {
            Some(CItem::Clip(c)) => t.len.0 <= c.len.0.saturating_sub(taken),
            _ => true,
        };
        if !room(i.checked_sub(1), taken) || !room(i.checked_add(1), left) {
            hard.insert(i);
        }
    }
    hard
}

/// What a transition that becomes a cut takes of the clip before it and of the one after it.
fn trims(t: &CTransition) -> (i64, i64) {
    let cut = t.cut.0.clamp(0, t.len.0.max(0));
    (t.len.0.max(0) - cut, cut)
}

/// What the transitions beside the clip at `i` that become cuts take of its start and of its end.
fn cut_from(items: &[CItem], hard: &HashSet<usize>, i: usize) -> (i64, i64) {
    let cut = |at: Option<usize>| match at.filter(|at| hard.contains(at)).and_then(|at| items.get(at)) {
        Some(CItem::Transition(t)) => trims(t),
        _ => (0, 0),
    };
    (cut(i.checked_sub(1)).1, cut(i.checked_add(1)).0)
}

struct Leaf<'a> {
    index: usize,
    first: i64,
    /// The exact source offset that `first` rounds.
    start: Tick,
    /// The static gains along the way, multiplied.
    gain: f64,
    /// The outermost gain line along the way.
    line: Option<level::Line<'a>>,
}
fn samples(t: Tick, rate: u32) -> i64 {
    ticks_to_units(t, i64::from(rate), 1).0
}

impl Leaf<'_> {
    /// Begins this much later.
    fn skip(&mut self, by: i64, rate: u32) -> Result<()> {
        let later = |t: Tick| t.0.checked_add(by).map(Tick).ok_or_else(|| bad("source offset overflow"));
        self.start = later(self.start)?;
        self.first = samples(self.start, rate);
        if let Some(line) = &mut self.line {
            line.begins = later(line.begins)?;
        }
        Ok(())
    }
}

fn leaf<'a>(doc: &'a Document, outer: &'a CClip, rate: u32) -> Result<Leaf<'a>> {
    let mut clip = outer;
    let mut start = Tick::ZERO;
    let mut gain = 1.0;
    let mut line = None;
    for _ in 0..=16 {
        // Where the edit begins in this clip, which its gain line counts from.
        let begins = start;
        // The nested offsets add up exactly and are rounded to samples once: rounding each would
        // put a clip whose offsets aren't whole samples (29.97 fps at 48 kHz) a sample out.
        start = Tick(start.0.checked_add(clip.start.0).ok_or_else(|| bad("source offset overflow"))?);
        let first = samples(start, rate);
        match &clip.gain {
            Some(Gain::Constant(g)) => gain *= g,
            Some(Gain::Varying { linear, points }) if line.is_none() => line = Some(level::Line { begins, linear: *linear, points }),
            _ => {}
        }
        let src = doc.sources.get(clip.source).ok_or_else(|| bad("edit names a missing source"))?;
        let Some(n) = src.nested else { return Ok(Leaf { index: clip.source, first, start, gain, line }) };
        let nested = doc.nested.get(n).ok_or_else(|| bad("edit names a missing nested composition"))?;
        let [track] = nested.tracks.as_slice() else { return Err(bad("nested edit does not address one sound slot")) };
        let [CItem::Clip(inner)] = track.items.as_slice() else { return Err(bad("nested sequence needs multiple edits or gaps")) };
        let end = start.0.checked_add(outer.len.0).ok_or_else(|| bad("source offset overflow"))?;
        if track.kind != CKind::Sound || first < 0 || samples(Tick(end), rate) > samples(inner.len, rate) {
            return Err(bad("edit outside nested sound slot"));
        }
        clip = inner;
    }
    Err(bad("too many nested compositions"))
}

/// Builds and checks the selected tracks from the AAF's metadata and returns them with the step
/// that reads their sources' audio, which the caller runs only after its own destination checks.
pub(super) fn import(token: &Value, params: &Value) -> Result<(Imported, super::Decode)> {
    let path = token["path"].as_str().ok_or_else(|| bad("missing AAF path"))?;
    let dir = params["media_dir"].as_str().ok_or_else(|| bad("missing media folder"))?;
    let mut opened = open(path, dir)?.ok_or_else(|| bad("embedded AAF changed since analysis"))?;
    let c = composition(opened.preview.document(), token["composition"].as_str())?;
    opened.token["composition"] = json!(c.aaf_mob_id);
    if *token != opened.token {
        return Err(bad("AAF changed since analysis; analyze it again"));
    }
    let tracks: Vec<_> = c.tracks.iter().filter(|t| t.kind == CKind::Sound).collect();
    let selected = selection(params, tracks.len())?;
    let chosen = tracks.iter().enumerate().filter(|(i, _)| selected.contains(i)).map(|(_, t)| *t);
    unnamed(chosen.clone(), &mut opened.warnings);
    approximations(&opened.preview, chosen, &mut opened.warnings);
    let with_markers = super::with_markers(params)?;
    omissions(c, with_markers, &mut opened.warnings);
    let mut builder = Builder {
        reader: &opened.preview,
        session: {
            let mut s = session(c, &mut opened.warnings)?;
            if with_markers {
                s.markers = markers(c);
            }
            s
        },
        sources: HashMap::new(),
        handles: Vec::new(),
        samples: 0,
        limited: 0,
        lines: LineNotes::default(),
    };
    for (i, t) in tracks.into_iter().enumerate().filter(|(i, _)| selected.contains(i)) {
        builder.track(t).map_err(|e| bad(format!("track {} ({}): {e}", i + 1, track_name(t))))?;
    }
    builder.lines.warn(&mut opened.warnings);
    if builder.limited > 0 {
        opened.warnings.push(format!(
            "Clip gain outside the editor's range ({} to +{} dB) was limited to it ({} occurrences)",
            level::MIN_DB,
            level::MAX_DB,
            builder.limited
        ));
    }
    // All selected edits and the aggregate pool size are checked; no audio has been read yet.
    let Builder { session, sources, handles, .. } = builder;
    let Opened { preview, stamp, .. } = opened;
    let read_audio: super::Decode = Box::new(move |incoming: &mut Session| {
        for (index, id) in sources {
            let buffer = decode(&preview, index)?;
            incoming.pool.insert(id, Arc::new(SourceAudio::new(buffer)));
        }
        // A save in place during the reads changes the open file's size or modification time;
        // the caller then discards the staged audio.
        stamp.check_unchanged()
    });
    Ok((Imported { session, report: Report { warnings: opened.warnings, handles } }, read_audio))
}

/// One edit of a sound track that the import supports, as [`check_track`] found it.
struct Edit<'a> {
    clip: &'a CClip,
    leaf: Leaf<'a>,
    level: Level,
    /// Timeline position and length, in samples.
    start: i64,
    len: i64,
    fade_in: Fade,
    fade_out: Fade,
    /// Sample frames in the edit's source.
    frames: i64,
}

/// A sound track whose every edit the import supports.
struct CheckedTrack<'a> {
    layout: Option<ChannelFormat>,
    edits: Vec<Edit<'a>>,
}

/// Whether the import supports every edit of a sound track at the session's sample rate `sr`,
/// judged from the AAF's metadata alone (no audio is read): the timeline range, nested edits, the
/// channel layout, embedded PCM, the source window and rate, gain and transitions. The preview flags
/// a track this refuses, and the import checks each selected track with it before reading audio, so
/// the two agree.
fn check_track<'a>(reader: &'a Media, sr: u32, t: &'a CTrack) -> Result<CheckedTrack<'a>> {
    let doc = reader.document();
    let mut pos = Tick::ZERO;
    let mut edits = Vec::new();
    let mut layout = None;
    let mut levels = Levels::default();
    // Each source's full decoded size, counted once however many of the track's edits use it.
    let mut full_sources: HashMap<usize, u64> = HashMap::new();
    let hard = hard_cuts(&t.items);
    for (i, item) in t.items.iter().enumerate() {
        let delta = if matches!(item, CItem::Transition(_)) { -item.len().0 } else { item.len().0 };
        let end = Tick(pos.0.checked_add(delta).ok_or_else(|| bad("timeline overflow"))?);
        if !(0..=MAX_POSITION).contains(&samples(end, sr)) {
            return Err(bad("timeline outside supported range"));
        }
        if let CItem::Clip(c) = item {
            let mut l = leaf(doc, c, sr)?;
            // A cut in the place of a transition takes a part of the clips on both sides.
            let (head, tail) = cut_from(&t.items, &hard, i);
            let exact = Tick(c.len.0.saturating_sub(head).saturating_sub(tail));
            if exact.0 < 0 {
                return Err(bad("transition exceeds clip duration"));
            }
            let overflow = || bad("timeline overflow");
            let begins = pos.0.checked_add(head).ok_or_else(overflow)?;
            let ends = end.0.checked_sub(tail).ok_or_else(overflow)?;
            let (start, stop) = (samples(Tick(begins), sr), samples(Tick(ends), sr));
            if head.saturating_add(tail) > 0 && start == stop {
                // The cuts on its two sides meet, so the clips beside it do too.
                pos = end;
                continue;
            }
            if head > 0 {
                l.skip(head, sr)?;
            }
            let src = &doc.sources[l.index];
            let mut len = stop - start;
            let this = match src.channels {
                1 => ChannelFormat::Mono,
                2 => ChannelFormat::Stereo,
                _ => return Err(bad("unsupported channel layout")),
            };
            if layout.replace(this).is_some_and(|old| old != this) {
                return Err(bad("mixed channel layouts on track"));
            }
            let frames = source_window(reader, sr, &mut l, &mut len, exact)?;
            let level = levels.level(l.gain, l.line.as_ref(), exact, len, sr)?;
            // A fade spans the clip's own rounded edge and the rounded edge of its neighbour,
            // so two fades that meet share one boundary sample.
            let transition = |at: Option<usize>| match at.filter(|at| !hard.contains(at)).and_then(|at| t.items.get(at)) {
                Some(CItem::Transition(tr)) => (tr.len.0, reader.fade_shape(&tr.effect)),
                _ => (0, FadeShape::default()),
            };
            let (len_in, shape_in) = transition(i.checked_sub(1));
            let (len_out, shape_out) = transition(i.checked_add(1));
            let edge = |t: Option<i64>| t.map(|t| samples(Tick(t), sr)).ok_or_else(|| bad("timeline overflow"));
            let fade_in = edge(begins.checked_add(len_in))? - start;
            // An edit shortened to its source's end can end before a fade-out of no length would start.
            let fade_out = (start + len - edge(ends.checked_sub(len_out))?).max(0);
            // A transition as long as the edit spans all of its rounded timeline edges, however the
            // edit was shortened.
            if fade_in > stop - start || fade_out > len {
                return Err(bad("transition exceeds clip duration"));
            }
            let fade_in = fade_in.min(len);
            // The edit model has only pairwise crossfades: a clip's two fades may not overlap.
            if fade_in + fade_out > len {
                return Err(bad("overlapping transitions on one clip"));
            }
            let size =
                u64::try_from(frames).ok().and_then(|n| n.checked_mul(u64::from(src.channels))).ok_or_else(|| bad("source length overflow"))?;
            full_sources.insert(l.index, size);
            let fade = |len, shape| Fade { len, shape, curvature: 0.0 };
            edits.push(Edit { clip: c, leaf: l, level, start, len, fade_in: fade(fade_in, shape_in), fade_out: fade(fade_out, shape_out), frames });
        }
        pos = end;
    }
    // A track whose sources alone exceed the import's decoded budget can never be imported.
    if full_sources.values().try_fold(0u64, |sum, n| sum.checked_add(*n)).is_none_or(|n| n > crate::io::MAX_IMPORT_SAMPLES as u64) {
        return Err(bad("the track's full sources exceed the decoded import limit"));
    }
    Ok(CheckedTrack { layout, edits })
}

/// Checks an edit's source window from the source's PCM descriptor and returns the source's length
/// in frames. `len` is the edit's length between its rounded timeline edges and `exact_len` its
/// length before rounding. When the window goes past the source's end only because of that
/// rounding, `leaf.first` is moved back so the window ends at the source's end. Where there is no
/// audio before it to move back to, `len` is shortened instead.
fn source_window(reader: &Media, sr: u32, leaf: &mut Leaf, len: &mut i64, exact_len: Tick) -> Result<i64> {
    let s = &reader.document().sources[leaf.index];
    let pcm = reader.pcm(leaf.index).ok_or_else(|| bad(reader.no_pcm(leaf.index)))?;
    let frames = i64::try_from(pcm.frames).map_err(|_| bad("source length overflow"))?;
    if s.sample_rate != sr {
        return Err(bad(format!("{} is {} Hz, not the composition's {sr} Hz", s.name, s.sample_rate)));
    }
    let mut end = leaf.first.checked_add(*len).ok_or_else(|| bad("edit length overflow"))?;
    // The offset and the two timeline edges are rounded to samples separately. At a frame rate
    // whose frames are not whole samples (29.97 fps at 48 kHz) the window can then end a sample
    // past a source that the edit's exact end, rounded once, still fits.
    let exact_end = leaf.start.0.checked_add(exact_len.0).ok_or_else(|| bad("edit length overflow"))?;
    if end > frames && samples(Tick(exact_end), sr) <= frames {
        let over = end - frames;
        let back = over.min(leaf.first.max(0));
        leaf.first -= back;
        *len -= over - back;
        end = frames;
    }
    if *len <= 0 || leaf.first < 0 || end > frames {
        return Err(bad(format!("{} has an edit outside its source's audio", s.name)));
    }
    Ok(frames)
}

/// The edit's name: the clip's own, or, as OMF has none on a clip, its source's.
fn clip_name<'a>(reader: &'a Media, edit: &'a Edit) -> &'a str {
    if edit.clip.name.is_empty() { &reader.document().sources[edit.leaf.index].name } else { &edit.clip.name }
}

struct Builder<'a> {
    reader: &'a Media,
    session: Session,
    sources: HashMap<usize, SourceId>,
    handles: Vec<HandleReport>,
    samples: u64,
    /// Clips whose gain was limited to the editor's range.
    limited: usize,
    lines: LineNotes,
}
impl Builder<'_> {
    fn track(&mut self, t: &CTrack) -> Result<()> {
        let checked = check_track(self.reader, self.session.sample_rate.hz(), t)?;
        self.lines.add(&checked);
        let mut clips = Vec::with_capacity(checked.edits.len());
        for edit in checked.edits {
            let id = self.source_for_edit(&edit)?;
            let mut clip = Clip::audio(ClipId(self.session.alloc()), clip_name(self.reader, &edit), id, edit.leaf.first, edit.start, edit.len);
            clip.muted = edit.level.muted;
            clip.gain_db = edit.level.db;
            clip.gain_env = edit.level.line;
            self.limited += usize::from(edit.level.limited);
            clip.fade_in = edit.fade_in;
            clip.fade_out = edit.fade_out;
            clips.push(clip);
        }
        let mut track = Track::new(
            TrackId(self.session.alloc()),
            track_name(t),
            TrackKind::Audio,
            checked.layout.unwrap_or(ChannelFormat::Mono),
            self.session.next_track_color(),
        );
        track.playlist_mut().ok_or_else(|| bad("missing playlist"))?.clips = clips;
        self.session.tracks.push(track);
        Ok(())
    }

    /// Reports the edit's handles and returns its source, created on first use and counted once
    /// against the decoded import budget of the whole selection.
    fn source_for_edit(&mut self, edit: &Edit) -> Result<SourceId> {
        let end = edit.leaf.first + edit.len;
        self.handles.push(HandleReport { clip: clip_name(self.reader, edit).to_owned(), before: edit.leaf.first, after: edit.frames - end });
        if let Some(&id) = self.sources.get(&edit.leaf.index) {
            return Ok(id);
        }
        let s = &self.reader.document().sources[edit.leaf.index];
        let frames = u64::try_from(edit.frames).map_err(|_| bad("source length overflow"))?;
        let channels = u16::try_from(s.channels).map_err(|_| bad("unsupported channels"))?;
        self.samples = frames
            .checked_mul(u64::from(channels))
            .and_then(|n| self.samples.checked_add(n))
            .filter(|n| *n <= crate::io::MAX_IMPORT_SAMPLES as u64)
            .ok_or_else(|| bad("selected full sources exceed the decoded import limit; select fewer tracks"))?;
        let id = SourceId(self.session.alloc());
        self.session.sources.push(Source {
            id,
            name: s.name.clone(),
            path: String::new(),
            channels,
            frames,
            sample_rate: s.sample_rate,
            format: FileFormat::Wav,
            media_identity: None,
            original_media_identity: None,
            reference: Default::default(),
            time_reference: 0,
            unsaved: true,
        });
        self.sources.insert(edit.leaf.index, id);
        Ok(id)
    }
}

/// Decodes one embedded source in bounded blocks.
fn decode(reader: &Media, index: usize) -> Result<craft_audio::AudioBuffer> {
    let s = &reader.document().sources[index];
    let pcm = reader.pcm(index).ok_or_else(|| bad("missing PCM descriptor"))?;
    let frames = pcm.frames;
    let channels = u16::try_from(s.channels).map_err(|_| bad("unsupported channels"))?;
    let file_channels = u16::try_from(s.file_channels).map_err(|_| bad("unsupported file channels"))?;
    let mut buffer = craft_audio::AudioBuffer::new(s.sample_rate, channels, frames as usize);
    let mut done = 0;
    while done < frames {
        let count = (frames - done).min((64 * 1024 / u64::from(pcm.block_align)).max(1));
        let mut wav = craft_audio::pcm_wav_header((count * u64::from(pcm.block_align)) as u32, file_channels, s.sample_rate, s.bits);
        reader.copy_pcm(index, done, count, &mut wav)?;
        if !wav.len().is_multiple_of(2) {
            wav.push(0);
        }
        let (_, chunk) = craft_audio::decode(&wav, Some("wav")).map_err(|e| bad(e.to_string()))?;
        for (i, dest) in buffer.channels.iter_mut().enumerate() {
            let input = s.channel.map_or(i, |c| c as usize);
            let values = chunk.channels.get(input).filter(|v| v.len() == count as usize).ok_or_else(|| bad("invalid PCM channel or frame count"))?;
            dest[done as usize..(done + count) as usize].copy_from_slice(values);
        }
        done += count;
    }
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two OMF compositions can be told apart and chosen, as the window offers them; the shared
    /// writer writes only one per file, so this checks the document.
    #[test]
    fn several_omf_compositions_can_be_chosen_by_id() {
        let named = |name: &str| Composition {
            name: name.into(),
            aaf_mob_id: None,
            rate: craft_aaf::time::FrameRate::FPS_25,
            sample_rate: 48000,
            width: 0,
            height: 0,
            start_tc: 0,
            drop: false,
            tracks: Vec::new(),
            markers: Vec::new(),
        };
        let mut doc = Document { compositions: vec![named("Reel 1"), named("Reel 2")], ..Default::default() };
        number_compositions(&mut doc);
        let id = doc.compositions[1].aaf_mob_id.clone().unwrap();
        assert_eq!(composition(&doc, Some(&id)).unwrap().name, "Reel 2");
        let choices = composition(&doc, None).unwrap_err().to_string();
        assert!(choices.contains("Reel 1") && choices.contains(&id), "{choices}");
    }
}
