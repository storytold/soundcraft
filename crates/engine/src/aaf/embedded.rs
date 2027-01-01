//! Map a seekable AAF preview onto editable SoundCraft tracks. Selected tracks share complete decoded sources
//! and each edit retains its original source offset. The caller commits the completely built session in one undo step.
use super::{bad, selection};
mod level;
use crate::{Engine, Result};
use craft_aaf::{
    aaf::preview::{Pcm, Preview},
    model::{CClip, CItem, CKind, CMarker, CTrack, CTransition, Composition, Document, Gain, ticks_to_units},
    time::Tick,
};
use level::{Kept, Level, Levels};
use serde_json::{Value, json};
use soundcraft_interchange::{
    HandleReport, Imported, Rational, Report,
    aaf::{LinkedFiles, mob_urn_from_hex},
    note_long_names, shorten_name, shorten_names,
};
use soundcraft_model::{
    ChannelFormat, Clip, ClipId, Fade, FadeShape, FileFormat, MAX_COMMENT_CHARS, MAX_NAME_CHARS, MarkerId, MarkerKind, MemoryLocation, Session,
    Source, SourceAudio, SourceId, Track, TrackId, TrackKind,
};
use soundcraft_time::{FrameRate, MAX_POSITION, SampleRate, TimeFormat};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

/// The largest OMF file read: the reader takes the whole file in memory and the embedded audio is
/// copied out of it once more.
const MAX_OMF_BYTES: u64 = 1 << 30;

/// The most embedded audio the shared OMF reader returns for one source. It leaves a larger one
/// out of the document without a warning (storytold/craft-libs#7189), so the import names it.
const MAX_OMF_SOURCE_BYTES: u64 = 16 << 20;

/// A WAV, AIFF or MXF recording outside the AAF, or why it can't be used.
type Linked = std::result::Result<soundcraft_interchange::Media, String>;

/// Where the embedded audio comes from: an AAF read by seeking, or an OMF read whole.
enum Media {
    Aaf {
        preview: Box<Preview>,
        /// By the document's source: the files that the composition's tracks use beside the embedded audio ([`link`]).
        files: HashMap<usize, Linked>,
        /// The sources that take none of the import's memory, or are counted only when they are read.
        free: HashSet<usize>,
    },
    Omf {
        doc: Document,
        file_bytes: u64,
    },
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
            Media::Aaf { preview: p, .. } => p.document(),
            Media::Omf { doc, .. } => doc,
        }
    }

    fn is_embedded(&self, source: usize) -> bool {
        match self {
            Media::Aaf { preview: p, .. } => p.is_embedded(source),
            Media::Omf { doc, .. } => doc.sources.get(source).is_some_and(|s| s.embedded.is_some()),
        }
    }

    /// The OMF reader converts embedded WAVE and AIFF audio to little-endian PCM. 8-bit audio is
    /// refused: its import was never checked against a real file.
    fn pcm(&self, source: usize) -> Option<Pcm> {
        match self {
            Media::Aaf { preview: p, .. } => p.pcm(source),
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
            Media::Aaf { preview: p, .. } => p.copy_pcm(source, first, frames, sink).map_err(|e| bad(e.to_string())),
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

    /// The file outside the AAF that holds a source's audio.
    fn linked(&self, source: usize) -> Option<&soundcraft_interchange::Media> {
        let Media::Aaf { files, .. } = self else { return None };
        files.get(&source)?.as_ref().ok()
    }

    /// Whether a recording takes none of the import's memory, or is counted when it is read.
    fn takes_nothing(&self, source: usize) -> bool {
        matches!(self, Media::Aaf { free, .. } if free.contains(&source))
    }

    fn channels(&self, source: usize) -> u32 {
        self.linked(source).map_or(self.document().sources[source].channels, |file| file.channels.into())
    }

    /// A source's length at its own rate.
    fn frames(&self, source: usize) -> Option<u64> {
        self.linked(source).map(|file| file.frames).or_else(|| Some(self.pcm(source)?.frames))
    }

    /// How much of the import's memory a source takes, with `frames` at the song's rate `sr`.
    fn cost(&self, source: usize, frames: u64, sr: u32) -> Option<u64> {
        match self.linked(source) {
            Some(file) if file.missing || self.takes_nothing(source) => Some(0),
            Some(file) => super::held_cost(frames, file.channels, file.sample_rate != sr),
            None => frames.checked_mul(self.document().sources[source].channels.into()),
        }
    }

    /// Why a source has no audio the import can read ([`Media::frames`] gave none), naming it.
    fn no_pcm(&self, source: usize) -> String {
        let s = &self.document().sources[source];
        if let Media::Aaf { files, .. } = self
            && let Some(Err(why)) = files.get(&source)
        {
            return format!("{}: {why}", s.name);
        }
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
            Ok(reader) => Media::Aaf { preview: Box::new(reader), files: HashMap::new(), free: HashSet::new() },
            Err(_) if stamp.bytes <= 512 << 20 => return Ok(None), // Preserve the external reader's diagnostics.
            Err(e) => return Err(bad(e.to_string())),
        }
    };
    if matches!(preview, Media::Aaf { .. }) && !(0..preview.document().sources.len()).any(|i| preview.is_embedded(i)) {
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
fn approximations<'a>(media: &Media, sr: u32, tracks: impl IntoIterator<Item = &'a CTrack>, warnings: &mut Vec<String>) {
    let (mut transitions, mut lines, mut cuts, mut shortened, mut covered) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for track in tracks {
        let places = arrange(&track.items, sr);
        cuts += places.cuts;
        shortened += places.shortened.len();
        covered += places.covered.len();
        for (i, item) in track.items.iter().enumerate() {
            match item {
                CItem::Transition(t) if places.faded.contains(&i) && media.fade_shape(&t.effect) == FadeShape::EqualPower => transitions += 1,
                CItem::Clip(c) if several_lines(media.document(), c) => lines += 1,
                _ => {}
            }
        }
    }
    if cuts > 0 {
        warnings.push(format!("Fades that don't fit in their clip beside its other fade become hard cuts ({cuts} occurrences)"));
    }
    if shortened > 0 {
        warnings.push(format!("Fades from or into silence that don't fit are shortened ({shortened} occurrences)"));
    }
    if covered > 0 {
        warnings.push(format!("Clips that lie wholly under such fades are left out ({covered} occurrences)"));
    }
    if transitions > 0 {
        warnings.push(format!("Sound transitions become equal-power fades ({transitions} occurrences)"));
    }
    if lines > 0 {
        warnings.push(format!("Clip gain lines inside a nested clip that has its own gain line are bypassed ({lines} occurrences)"));
    }
}

/// Notes each of these sources whose audio is converted to the composition's rate `sr`.
fn conversions(reader: &Media, used: impl IntoIterator<Item = usize>, sr: u32, warnings: &mut Vec<String>) {
    let used: BTreeSet<usize> = used.into_iter().collect();
    let there = used.into_iter().filter(|&i| reader.linked(i).is_none_or(|file| !file.missing));
    for s in there.filter_map(|i| reader.document().sources.get(i)).filter(|s| s.sample_rate != sr) {
        warnings.push(format!("Converted to the song's sample rate: {} is {} Hz, the song {sr} Hz", s.name, s.sample_rate));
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

/// The composition's name or, when it has none, the file's, as the external reader does.
fn song_name(c: &Composition, path: &str) -> String {
    let stem = || Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned());
    if c.name.trim().is_empty() { stem().unwrap_or_default() } else { c.name.clone() }
}

fn session(c: &Composition, path: &str, warnings: &mut Vec<String>) -> Result<Session> {
    let sr = SampleRate::new(c.sample_rate).map_err(|e| bad(e.to_string()))?;
    let mut s = Session::new(song_name(c, path), sr);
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
        .first_sample(c.sample_rate)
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

/// Finds the files outside the AAF that these sound tracks of a composition with embedded audio use, as an import
/// of a song that has only such files does. One that can't be used says why, and refuses only the tracks that
/// use it. Gives the files of the `wanted` tracks, by their place. The others help too to tell what a missing
/// file is, as they do in the preview.
fn link<'a>(
    engine: &Engine,
    opened: &Opened,
    rate: u32,
    tracks: impl IntoIterator<Item = &'a CTrack>,
    wanted: impl Fn(usize) -> bool,
    dir: &str,
    warnings: &mut Vec<String>,
) -> Result<HashMap<usize, Linked>> {
    let doc = opened.preview.document();
    let on_tracks: Vec<BTreeSet<usize>> = tracks
        .into_iter()
        .map(|t| t.items.iter().filter_map(|i| if let CItem::Clip(cl) = i { Some(leaf(doc, cl, rate).ok()?.index) } else { None }).collect())
        .collect();
    let wanted: BTreeSet<usize> = on_tracks.iter().enumerate().filter(|(t, _)| wanted(*t)).flat_map(|(_, used)| used).copied().collect();
    let outside: BTreeSet<usize> = on_tracks.iter().flatten().copied().filter(|&i| !opened.preview.is_embedded(i)).collect();
    if outside.is_disjoint(&wanted) || !matches!(opened.preview, Media::Aaf { .. }) {
        return Ok(HashMap::new());
    }
    let (file, path) = crate::io::open_aaf(opened.token["path"].as_str().unwrap_or_default(), dir)?;
    let stamp = crate::io::AafStamp::new(&file)?;
    if (stamp.bytes, &stamp.modified_ns) != (opened.stamp.bytes, &opened.stamp.modified_ns) {
        return Err(bad("the AAF changed while it was read; analyze it again"));
    }
    let named = LinkedFiles::read(std::io::BufReader::new(file));
    let base = path.parent().unwrap_or(Path::new(""));
    let mut media = crate::io::BesideAaf::new(&path, dir)?;
    let folder = crate::io::MediaFolder::new(dir)?;
    let mut find = |i: usize, channels: Option<u32>| -> Result<(soundcraft_interchange::Media, Option<String>)> {
        let s = &doc.sources[i];
        if s.channel.is_some() {
            return Err(bad("one channel of a recording with several can't be used"));
        }
        let named = named.as_ref().map_err(|e| bad(e.to_string()))?;
        let (mut file, from) = named.find(&s.key, s.path.as_deref(), channels, base, &mut media).map_err(|e| bad(e.to_string()))?;
        if file.sample_rate != s.sample_rate {
            return Err(bad(format!("the AAF says both {} Hz and {} Hz for it", s.sample_rate, file.sample_rate)));
        }
        if file.file_reference.is_none() {
            file.path = crate::io::media_file_path(&file.path, &folder)?;
            // The AIFF decoder already limits the reported length to the frames present.
            if !file.missing && !file.aiff {
                crate::io::check_whole_wav(Path::new(&file.path))?;
            }
        } else if file.sample_rate != rate {
            return Err(bad(format!("an MXF recording at {} Hz can't be used in a song at {rate} Hz", file.sample_rate)));
        } else {
            #[cfg(any(unix, windows))]
            {
                file.path = super::linked::hint(engine, &file, Path::new(dir))?;
            }
            #[cfg(not(any(unix, windows)))]
            return Err(bad("MXF recordings need the desktop app"));
        }
        Ok((file, from))
    };
    let _ = engine;
    let mut files: HashMap<usize, Linked> = HashMap::new();
    let mut relinked = Vec::new();
    let mut keep = |i: usize, found: Result<(soundcraft_interchange::Media, Option<String>)>, files: &mut HashMap<usize, Linked>| {
        let found = found.map_err(|e| e.to_string()).map(|(file, from)| {
            relinked.extend(from.filter(|_| wanted.contains(&i)).map(|from| format!("Relinked {from} -> {}", file.path)));
            file
        });
        files.insert(i, found);
    };
    for &i in &outside {
        keep(i, find(i, None), &mut files);
    }
    // A WAV that isn't there may not say how many channels it has. The rest of its track does, and that can be
    // another such WAV, known from a track of its own.
    let known = |i: usize, files: &HashMap<usize, Linked>| match files.get(&i) {
        Some(file) => file.as_ref().ok().map(|f| u32::from(f.channels)),
        None => Some(doc.sources[i].channels),
    };
    let mut unknown: Vec<usize> = outside.iter().copied().filter(|&i| doc.sources[i].channel.is_none() && known(i, &files).is_none()).collect();
    loop {
        let before = unknown.len();
        unknown.retain(|&i| {
            let channels = on_tracks.iter().filter(|t| t.contains(&i)).flatten().find_map(|&other| known(other, &files));
            if let Some(channels) = channels {
                keep(i, find(i, Some(channels)), &mut files);
            }
            channels.is_none()
        });
        if unknown.is_empty() || unknown.len() == before {
            break;
        }
    }
    files.retain(|i, _| wanted.contains(i));
    warnings.append(&mut relinked);
    for file in outside.iter().filter_map(|i| files.get(i)?.as_ref().ok()).filter(|f| f.missing) {
        warnings.push(format!("Missing media: {}; its clips are kept without sound", file.path));
    }
    Ok(files)
}

/// Where the audio of a track's clips is.
#[derive(Default)]
struct Storage {
    embedded: usize,
    wav: usize,
    aiff: usize,
    mxf: usize,
    /// How many of the linked clips have a file that isn't there.
    offline: usize,
}

impl Storage {
    /// `sources` has the source of each clip, and `offline` those that aren't there.
    fn of(reader: &Media, offline: &HashSet<usize>, sources: impl IntoIterator<Item = usize>) -> Self {
        let mut out = Self::default();
        for i in sources {
            match reader.linked(i) {
                None => out.embedded += 1,
                Some(file) if file.file_reference.is_some() => out.mxf += 1,
                Some(file) if file.aiff => out.aiff += 1,
                Some(file) if file.missing => {}
                Some(_) => out.wav += 1,
            }
            out.offline += usize::from(offline.contains(&i));
        }
        out
    }

    fn json(&self) -> Value {
        let mut storage = json!({"embedded": self.embedded, "wav": self.wav, "mxf": self.mxf, "offline": self.offline});
        if self.aiff > 0 {
            storage["aiff"] = json!(self.aiff);
        }
        storage
    }

    fn note(&self, track: &str) -> String {
        let kinds = [
            (self.embedded, "inside the AAF"),
            (self.wav, "in WAV files"),
            (self.aiff, "in AIFF files"),
            (self.mxf, "in MXF recordings"),
            (self.offline, "offline"),
        ];
        let parts: Vec<_> = kinds.iter().filter(|(n, _)| *n > 0).map(|(n, place)| format!("{n} {place}")).collect();
        format!("Clips of {track}: {}", parts.join(", "))
    }
}

/// Gives the opened AAF the files it uses beside its embedded audio.
fn set_files(opened: &mut Opened, found: HashMap<usize, Linked>) {
    if let Media::Aaf { files, .. } = &mut opened.preview {
        *files = found;
    }
}

/// The files that can't be found now, and why for the MXF recordings: [`link`] names the WAVs. No audio is decoded.
fn offline(engine: &Engine, reader: &Media, dir: &str, warnings: &mut Vec<String>) -> HashSet<usize> {
    let mut out = HashSet::new();
    #[cfg(any(unix, windows))]
    if let Media::Aaf { files, .. } = reader {
        let mut finder = crate::io::managed::Finder::for_import(engine, Path::new(dir));
        let files: BTreeMap<usize, &Linked> = files.iter().map(|(i, f)| (*i, f)).collect();
        for (i, file) in files.into_iter().filter_map(|(i, f)| Some((i, f.as_ref().ok()?))) {
            if file.missing {
                out.insert(i);
            } else if let Some(identity) = &file.file_reference
                && let Err(why) = finder.peek(identity, Path::new(&file.path))
            {
                warnings.push(format!("Offline: {}: {why}", file.name));
                out.insert(i);
            }
        }
    }
    let _ = (engine, reader, dir, warnings);
    out
}

pub(super) fn analyze(engine: &Engine, path: &str, dir: &str, id: Option<&str>) -> Result<Analysis> {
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
    let mut found = Vec::new();
    let files = link(engine, &opened, c.sample_rate, c.tracks.iter().filter(|t| t.kind == CKind::Sound), |_| true, dir, &mut found)?;
    let mixed = !files.is_empty();
    set_files(&mut opened, files);
    let offline = offline(engine, &opened.preview, dir, &mut found);
    if let Media::Aaf { free, .. } = &mut opened.preview {
        free.clone_from(&offline);
    }
    opened.warnings.append(&mut found);
    let doc = opened.preview.document();
    let c = composition(doc, id)?;
    let mut s = session(c, path, &mut opened.warnings)?;
    // The names the import shortens.
    let mut long = usize::from(shorten_name(&mut s.name));
    let mut named = HashSet::new();
    opened.token["composition"] = json!(c.aaf_mob_id);
    // The sources this composition's sound edits use, as the external preview counts them.
    let mut used = HashSet::new();
    let mut refused = Vec::new();
    // Where the clips of each track are, for a song that has them in several places.
    let mut stored = Vec::new();
    let mut imported = Vec::new();
    let mut lines = LineNotes::default();
    let mut levels = Levels::default();
    let tracks: Vec<_> = c
        .tracks
        .iter()
        .filter(|t| t.kind == CKind::Sound)
        .enumerate()
        .map(|(index, t)| {
            let clips = t.items.iter().filter_map(|i| if let CItem::Clip(cl) = i { Some(cl) } else { None });
            let leaves: Vec<_> = clips.clone().filter_map(|cl| leaf(doc, cl, c.sample_rate).ok()).map(|l| l.index).collect();
            used.extend(leaves.iter().copied());
            let channels = leaves.iter().map(|&i| opened.preview.channels(i)).max();
            // The checks the import makes, from the file's metadata: no audio is read here.
            let mut name = track_name(t);
            let long_name = shorten_name(&mut name);
            match check_track(&opened.preview, s.sample_rate.hz(), t, &mut levels) {
                Ok(checked) => {
                    imported.extend(checked.edits.iter().map(|e| e.leaf.index));
                    lines.add(&checked);
                    let too_long = |name: &str| name.chars().nth(MAX_NAME_CHARS).is_some();
                    let clips_named = checked.edits.iter().filter(|edit| too_long(clip_name(&opened.preview, edit))).count();
                    let sources = checked.edits.iter().map(|edit| edit.leaf.index).filter(|&i| named.insert(i) && too_long(&doc.sources[i].name));
                    long += usize::from(long_name) + clips_named + sources.count();
                    let mut track =
                        json!({"index":index,"name":name,"channels":checked.format().channels(),"clips":checked.edits.len(),"importable":true});
                    if mixed {
                        let storage = Storage::of(&opened.preview, &offline, checked.edits.iter().map(|e| e.leaf.index));
                        stored.push(storage.note(&name));
                        track["storage"] = storage.json();
                    }
                    track
                }
                Err(e) => {
                    let problem = e.to_string();
                    if levels.preview_incomplete {
                        refused.push(format!("Track {} ({name}) was not fully checked: {problem}", index + 1));
                        return json!({"index":index,"name":name,"channels":channels,"clips":clips.count(),"importable":false,"preview_incomplete":true,"problem":problem});
                    }
                    refused.push(format!("Track {} ({name}) cannot be imported: {problem}", index + 1));
                    json!({"index":index,"name":name,"channels":channels,"clips":clips.count(),"importable":false,"problem":problem})
                }
            }
        })
        .collect();
    unnamed(c.tracks.iter().filter(|t| t.kind == CKind::Sound), &mut opened.warnings);
    if tracks.iter().any(|track| track["preview_incomplete"] == true) {
        opened.warnings.push("Separate imports can copy shared audio again. Import composition markers only once.".to_owned());
    }
    opened.warnings.extend(refused);
    opened.warnings.append(&mut stored);
    // With no rate tag and sound slots clocked at the picture rate, the reader assumes 48 kHz for
    // the composition. Audio all at one other rate is then all converted.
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
    conversions(&opened.preview, imported, c.sample_rate, &mut opened.warnings);
    approximations(&opened.preview, s.sample_rate.hz(), c.tracks.iter().filter(|t| t.kind == CKind::Sound), &mut opened.warnings);
    lines.warn(&mut opened.warnings);
    note_long_names(long, &mut opened.warnings);
    omissions(c, true, &mut opened.warnings);
    let linked = used.iter().filter(|&&i| opened.preview.linked(i).is_some_and(|f| f.file_reference.is_some())).count();
    let format = if matches!(opened.preview, Media::Omf { .. }) { "omf" } else { "aaf" };
    let mut plan = json!({"embedded_aaf":opened.token});
    // A mixed import resolves only the selected files again. Remember which headers we
    // actually saw, so a replacement with the same dimensions cannot change containers.
    for &i in &used {
        if let Some(file) = opened.preview.linked(i).filter(|f| !f.missing && f.file_reference.is_none()) {
            plan["pcm_aiff"][i.to_string()] = json!(file.aiff);
        }
    }
    Ok(Analysis::Embedded(
        json!({"plan":plan,"format":format,"name":s.name,"sample_rate":c.sample_rate,"frame_rate":s.frame_rate.label(),"timecode_start":s.timecode_start,
        "linked":linked,"separate_files":mixed,"start_timecode":s.format_position(0,TimeFormat::Timecode),"tracks":tracks,"sources":used.len(),"markers":c.markers.len(),"warnings":opened.warnings}),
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

/// Where a clip of a track comes in on the timeline, in ticks, and how far its fades reach into it.
struct Place {
    begins: i64,
    ends: i64,
    /// What is taken off the clip's start.
    head: i64,
    /// The end of the fade in and the start of the fade out.
    faded_in: i64,
    fades_out: i64,
}

/// Where the clips of a track come in, by their place in its items, and what became of the fades that don't fit.
#[derive(Default)]
struct Places {
    clips: HashMap<usize, Place>,
    /// The transitions that stay fades.
    faded: HashSet<usize>,
    /// How many became cuts.
    cuts: usize,
    /// The transitions beside a gap that don't fit: they are shorter, or what follows them comes in later.
    shortened: HashSet<usize>,
    /// The clips that the cuts beside them leave nothing of.
    covered: HashSet<usize>,
}

/// Places a track's clips from left to right. A clip's two fades can't overlap in the session, so of two clips
/// that dissolve into each other without room for it, the first ends and the second begins at one cut. A fade
/// from or into a gap keeps its clip whole and is only shortened: nothing else would sound there.
fn arrange(items: &[CItem], sr: u32) -> Places {
    let mut pos = 0i64;
    let mut spans = Vec::with_capacity(items.len());
    for item in items {
        let len = item.len().0.max(0);
        let transition = matches!(item, CItem::Transition(_));
        let from = if transition { pos.saturating_sub(len) } else { pos };
        let to = from.saturating_add(len);
        spans.push((from, to));
        pos = if transition { from } else { to };
    }
    let transition = |i: usize| match items.get(i) {
        Some(CItem::Transition(t)) => Some(t),
        _ => None,
    };
    let clip = |i: usize| spans.get(i).copied().filter(|_| matches!(items.get(i), Some(CItem::Clip(_))));
    let cut_point = |t: &CTransition, i: usize| spans[i].0.saturating_add(t.cut.0.clamp(0, t.len.0.max(0)));
    // Lengths that add up in frames can be a tick apart, so what fits is judged by the samples they fall on.
    let later = |a: i64, b: i64| samples(Tick(a), sr) > samples(Tick(b), sr);
    // The least the fade after a clip leaves of it: up to its cut, or all of it before a gap.
    let least = |i: usize, end: i64| match transition(i + 1) {
        Some(t) if clip(i + 2).is_some() => cut_point(t, i + 1).min(end),
        _ => end,
    };
    let mut out = Places::default();
    // Up to where the track is taken, and the cut that the next clip begins at.
    let (mut used, mut cut) = (0i64, None);
    // The fade into a gap that the track is taken up to the end of. It can be longer than the gap.
    let mut over = None;
    for i in 0..items.len() {
        let Some((start, end)) = clip(i) else { continue };
        let before = i.checked_sub(1).filter(|&b| transition(b).is_some());
        let (begins, faded_in) = match (before, cut.take()) {
            (_, Some(cut)) => (cut, cut),
            (Some(b), _) if b > 0 && clip(b - 1).is_some() => (start, spans[b].1),
            (Some(b), _) => {
                let begins = start.max(used);
                let faded_in = spans[b].1.min(least(i, end)).max(begins);
                if later(spans[b].1, faded_in) || later(begins, start) {
                    out.shortened.insert(b);
                }
                // A fade out that reaches past the end of the gap before this fade in delays the clip too.
                // One that fits the gap doesn't, even where the fade in is what delays the clip.
                let gap_ends = b.checked_sub(1).map_or(start, |g| spans[g].1);
                if later(used, gap_ends) {
                    out.shortened.extend(over);
                }
                out.faded.insert(b);
                (begins, faded_in)
            }
            _ => {
                // A fade out that is longer than the gap after it reaches into this clip, and maybe the next ones.
                if later(used, start) {
                    out.shortened.extend(over);
                }
                (start.max(used), start.max(used))
            }
        };
        let (ends, fades_out) = match (transition(i + 1), clip(i + 2)) {
            (None, _) => (end, end),
            (Some(_), None) => {
                let from = spans[i + 1].0.max(faded_in).min(end);
                if later(from, spans[i + 1].0) {
                    out.shortened.insert(i + 1);
                }
                out.faded.insert(i + 1);
                (end, from)
            }
            (Some(_), Some(next)) if !later(faded_in, spans[i + 1].0) && !later(end, least(i + 2, next.1)) => {
                out.faded.insert(i + 1);
                (end, spans[i + 1].0)
            }
            (Some(t), Some(next)) => {
                let at = cut_point(t, i + 1).min(end).min(next.1).max(faded_in);
                cut = Some(at);
                out.cuts += 1;
                (at, at)
            }
        };
        if later(ends, begins) {
            used = ends;
            over = Some(i + 1).filter(|&t| transition(t).is_some() && clip(i + 2).is_none());
            out.clips.insert(i, Place { begins, ends, head: begins.saturating_sub(start), faded_in, fades_out });
        } else if later(end, start) {
            out.covered.insert(i);
        }
    }
    out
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
    /// Begins this much later. `first` moves by `frames`, as far as the edit's rounded start on the timeline did,
    /// so what stays of it plays where it did.
    fn skip(&mut self, by: i64, frames: i64) -> Result<()> {
        let later = |t: Tick| t.0.checked_add(by).map(Tick).ok_or_else(|| bad("source offset overflow"));
        self.start = later(self.start)?;
        self.first = self.first.checked_add(frames).ok_or_else(|| bad("source offset overflow"))?;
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
pub(super) fn import(engine: &Engine, token: &Value, params: &Value) -> Result<(Imported, super::Decode)> {
    let path = token["path"].as_str().ok_or_else(|| bad("missing AAF path"))?;
    let dir = params["media_dir"].as_str().ok_or_else(|| bad("missing media folder"))?;
    let mut opened = open(path, dir)?.ok_or_else(|| bad("embedded AAF changed since analysis"))?;
    let c = composition(opened.preview.document(), token["composition"].as_str())?;
    opened.token["composition"] = json!(c.aaf_mob_id);
    if *token != opened.token {
        return Err(bad("AAF changed since analysis; analyze it again"));
    }
    let selected = selection(params, c.tracks.iter().filter(|t| t.kind == CKind::Sound).count())?;
    let mut found = Vec::new();
    let files = link(engine, &opened, c.sample_rate, c.tracks.iter().filter(|t| t.kind == CKind::Sound), |t| selected.contains(&t), dir, &mut found)?;
    for (&i, found) in &files {
        if let Ok(file) = found
            && !file.missing
            && file.file_reference.is_none()
            && let Some(aiff) = params["plan"]["pcm_aiff"].get(i.to_string())
            && aiff.as_bool() != Some(file.aiff)
        {
            return Err(bad(format!("media changed since analysis: {}", file.path)));
        }
    }
    let mixed = !files.is_empty();
    set_files(&mut opened, files);
    // Whether an MXF recording is there shows when it is read, which counts it then.
    if let Media::Aaf { files, free, .. } = &mut opened.preview {
        free.extend(files.iter().filter(|(_, f)| f.as_ref().is_ok_and(|f| f.file_reference.is_some())).map(|(i, _)| *i));
    }
    opened.warnings.append(&mut found);
    let c = composition(opened.preview.document(), token["composition"].as_str())?;
    let tracks: Vec<_> = c.tracks.iter().filter(|t| t.kind == CKind::Sound).collect();
    let chosen = tracks.iter().enumerate().filter(|(i, _)| selected.contains(i)).map(|(_, t)| *t);
    unnamed(chosen.clone(), &mut opened.warnings);
    approximations(&opened.preview, c.sample_rate, chosen, &mut opened.warnings);
    let with_markers = super::with_markers(params)?;
    omissions(c, with_markers, &mut opened.warnings);
    let mut builder = Builder {
        reader: &opened.preview,
        session: {
            let mut s = session(c, path, &mut opened.warnings)?;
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
        stored: mixed.then(Vec::new),
    };
    let mut levels = Levels::default();
    for (i, t) in tracks.into_iter().enumerate().filter(|(i, _)| selected.contains(i)) {
        builder.track(t, &mut levels).map_err(|e| bad(format!("track {} ({}): {e}", i + 1, track_name(t))))?;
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
    let rate = c.sample_rate;
    conversions(&opened.preview, builder.sources.keys().copied(), rate, &mut opened.warnings);
    // All selected edits and the aggregate pool size are checked; no audio has been read yet.
    let Builder { mut session, sources, handles, stored, samples: mut held, .. } = builder;
    let Opened { preview, stamp, warnings, .. } = opened;
    let mut report = Report { warnings, handles };
    shorten_names(&mut session, &mut report);
    let mut linked = super::FileReader::new(engine, dir, rate);
    let quality = engine.src_quality();
    let read_audio: super::Decode = Box::new(move |incoming: &mut Session, stopped: &dyn Fn() -> bool| {
        let mut offline = HashSet::new();
        for (index, id) in sources {
            if let Some(file) = preview.linked(index) {
                let src = incoming.sources.iter_mut().find(|s| s.id == id).ok_or_else(|| bad("source mapping missing"))?;
                let Some(audio) = linked.read(src, file, stopped)? else {
                    offline.insert(index);
                    continue;
                };
                if file.missing || preview.takes_nothing(index) {
                    let cost = super::held_cost(src.frames, file.channels, file.sample_rate != rate);
                    held = add_held(held, cost)?;
                }
                incoming.pool.insert(id, audio);
                continue;
            }
            let buffer = crate::io::at_rate(decode(&preview, index, stopped)?, rate, quality, crate::io::MAX_IMPORT_SAMPLES)
                .map_err(|e| bad(e.message("an embedded recording is too long to convert")))?;
            incoming.pool.insert(id, Arc::new(SourceAudio::new(buffer)));
        }
        // A save in place during the reads changes the open file's size or modification time;
        // the caller then discards the staged audio.
        stamp.check_unchanged()?;
        let note = |(name, clips): (String, Vec<usize>)| Storage::of(&preview, &offline, clips).note(&name);
        Ok(stored.into_iter().flatten().map(note).collect())
    });
    Ok((Imported { session, report }, read_audio))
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
    /// Sample frames in the edit's source, at the session's rate.
    frames: i64,
}

/// A sound track whose every edit the import supports.
struct CheckedTrack<'a> {
    layout: Option<ChannelFormat>,
    edits: Vec<Edit<'a>>,
}
impl CheckedTrack<'_> {
    /// The format the import creates the track with, which the preview states.
    fn format(&self) -> ChannelFormat {
        self.layout.unwrap_or(ChannelFormat::Mono)
    }
}

/// Whether the import supports every edit of a sound track at the session's sample rate `sr`,
/// judged from the AAF's metadata alone (no audio is read): the timeline range, nested edits, the
/// channel layout, embedded PCM, the source window and rate, gain and transitions. The preview flags
/// a track this refuses, and the import checks each selected track with it before reading audio, so
/// the two agree.
fn check_track<'a>(reader: &'a Media, sr: u32, t: &'a CTrack, levels: &mut Levels) -> Result<CheckedTrack<'a>> {
    let doc = reader.document();
    let mut edits = Vec::new();
    let mut layout = None;
    // The layout of a clip left out, for a track that has no other.
    let mut left_out = None;
    levels.begin_track();
    // What each source keeps in memory, counted once however many of the track's edits use it.
    let mut full_sources: HashMap<usize, u64> = HashMap::new();
    let places = arrange(&t.items, sr);
    for (i, item) in t.items.iter().enumerate() {
        if let CItem::Clip(c) = item {
            let channels = |l: &Leaf| match reader.channels(l.index) {
                1 => Some(ChannelFormat::Mono),
                2 => Some(ChannelFormat::Stereo),
                _ => None,
            };
            // A clip left out adds no audio, so what its source is doesn't matter, except for the layout of a track with no other.
            if places.covered.contains(&i) {
                if let Some(this) = leaf(doc, c, sr).ok().as_ref().and_then(channels) {
                    left_out.get_or_insert(this);
                }
                continue;
            }
            let mut l = leaf(doc, c, sr)?;
            let this = channels(&l).ok_or_else(|| bad("unsupported channel layout"))?;
            // A clip of no length has no place, and is refused.
            let Some(place) = places.clips.get(&i) else { return Err(bad("clip of no length")) };
            if samples(Tick(place.begins), sr) < 0 || samples(Tick(place.ends), sr) > MAX_POSITION {
                return Err(bad("timeline outside supported range"));
            }
            if layout.replace(this).is_some_and(|old| old != this) {
                return Err(bad("mixed channel layouts on track"));
            }
            let (start, stop) = (samples(Tick(place.begins), sr), samples(Tick(place.ends), sr));
            let exact = Tick(place.ends.saturating_sub(place.begins));
            // A cut in the place of a transition takes a part of the clip.
            if place.head > 0 {
                l.skip(place.head, start - samples(Tick(place.begins.saturating_sub(place.head)), sr))?;
            }
            let mut len = stop - start;
            let frames = source_window(reader, sr, &mut l, &mut len, exact)?;
            let level = levels.level(l.gain, l.line.as_ref(), exact, len, sr)?;
            // A fade spans the clip's own rounded edge and the rounded edge of its neighbour,
            // so two fades that meet share one boundary sample. An edit shortened to its source's
            // end has less room for them.
            let fade_in = (samples(Tick(place.faded_in), sr) - start).min(len);
            let fade_out = (start + len - samples(Tick(place.fades_out), sr)).clamp(0, len - fade_in);
            let shape = |at: Option<usize>| match at.filter(|at| places.faded.contains(at)).and_then(|at| t.items.get(at)) {
                Some(CItem::Transition(tr)) => reader.fade_shape(&tr.effect),
                _ => FadeShape::default(),
            };
            let (shape_in, shape_out) = (shape(i.checked_sub(1)), shape(i.checked_add(1)));
            let size = u64::try_from(frames).ok().and_then(|n| reader.cost(l.index, n, sr)).ok_or_else(|| bad("source length overflow"))?;
            full_sources.insert(l.index, size);
            let fade = |len, shape| Fade { len, shape, curvature: 0.0 };
            edits.push(Edit { clip: c, leaf: l, level, start, len, fade_in: fade(fade_in, shape_in), fade_out: fade(fade_out, shape_out), frames });
        }
    }
    // A track whose sources alone exceed the import's decoded budget can never be imported.
    if full_sources.values().try_fold(0u64, |sum, n| sum.checked_add(*n)).is_none_or(|n| n > crate::io::MAX_IMPORT_SAMPLES as u64) {
        return Err(bad("the track's full sources exceed the decoded import limit"));
    }
    Ok(CheckedTrack { layout: layout.or(left_out), edits })
}

/// Checks an edit's source window from the source's PCM descriptor and returns the source's length
/// in frames. `len` is the edit's length between its rounded timeline edges and `exact_len` its
/// length before rounding. When the window goes past the source's end only because of that
/// rounding, `leaf.first` is moved back so the window ends at the source's end. Where there is no
/// audio before it to move back to, `len` is shortened instead.
fn source_window(reader: &Media, sr: u32, leaf: &mut Leaf, len: &mut i64, exact_len: Tick) -> Result<i64> {
    let s = &reader.document().sources[leaf.index];
    let own = reader.frames(leaf.index).ok_or_else(|| bad(reader.no_pcm(leaf.index)))?;
    let frames = i64::try_from(own).map_err(|_| bad("source length overflow"))?;
    // Audio at another rate is converted to the composition's: from here on its length is the
    // converted one.
    let frames = if s.sample_rate == sr {
        frames
    } else {
        let channels = u16::try_from(reader.channels(leaf.index)).map_err(|_| bad("unsupported channels"))?;
        if SampleRate::new(s.sample_rate).is_err() || !crate::io::fits_whole(own, channels, s.sample_rate, sr) {
            return Err(bad(format!("{} is {} Hz and can't be converted to the composition's {sr} Hz", s.name, s.sample_rate)));
        }
        Rational(frames, i64::from(s.sample_rate)).samples(sr).map_err(|e| bad(e.to_string()))?
    };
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
    /// The name of each track and the sources of its clips, for a song that has them in several places.
    stored: Option<Vec<(String, Vec<usize>)>>,
}

/// The samples an import holds with one more source of this cost.
fn add_held(held: u64, cost: Option<u64>) -> Result<u64> {
    cost.and_then(|n| held.checked_add(n))
        .filter(|n| *n <= crate::io::MAX_IMPORT_SAMPLES as u64)
        .ok_or_else(|| bad("selected full sources exceed the decoded import limit; select fewer tracks"))
}
impl Builder<'_> {
    fn track(&mut self, t: &CTrack, levels: &mut Levels) -> Result<()> {
        let checked = check_track(self.reader, self.session.sample_rate.hz(), t, levels)?;
        self.lines.add(&checked);
        if let Some(stored) = &mut self.stored {
            stored.push((track_name(t), checked.edits.iter().map(|e| e.leaf.index).collect()));
        }
        let format = checked.format();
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
        let mut track = Track::new(TrackId(self.session.alloc()), track_name(t), TrackKind::Audio, format, self.session.next_track_color());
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
        let file = self.reader.linked(edit.leaf.index);
        let channels = u16::try_from(self.reader.channels(edit.leaf.index)).map_err(|_| bad("unsupported channels"))?;
        self.samples = add_held(self.samples, self.reader.cost(edit.leaf.index, frames, self.session.sample_rate.hz()))?;
        let id = SourceId(self.session.alloc());
        self.session.sources.push(Source {
            id,
            name: if s.name.is_empty() { file.map(|f| f.name.clone()).unwrap_or_default() } else { s.name.clone() },
            path: file.map(|f| f.path.clone()).unwrap_or_default(),
            channels,
            frames,
            sample_rate: self.session.sample_rate.hz(),
            format: match file {
                Some(f) if f.file_reference.is_some() => FileFormat::Mxf,
                Some(f) if f.aiff => FileFormat::Aiff,
                _ => FileFormat::Wav,
            },
            media_identity: file.and_then(|f| f.file_reference.clone()),
            original_media_identity: None,
            reference: Default::default(),
            time_reference: 0,
            unsaved: true,
        });
        self.sources.insert(edit.leaf.index, id);
        Ok(id)
    }
}

/// Decodes one embedded source in bounded blocks, giving up between them when `stopped` says to.
fn decode(reader: &Media, index: usize, stopped: &dyn Fn() -> bool) -> Result<craft_audio::AudioBuffer> {
    let s = &reader.document().sources[index];
    let pcm = reader.pcm(index).ok_or_else(|| bad("missing PCM descriptor"))?;
    let frames = pcm.frames;
    let channels = u16::try_from(s.channels).map_err(|_| bad("unsupported channels"))?;
    let file_channels = u16::try_from(s.file_channels).map_err(|_| bad("unsupported file channels"))?;
    let mut buffer = craft_audio::AudioBuffer::new(s.sample_rate, channels, frames as usize);
    let mut done = 0;
    while done < frames {
        if stopped() {
            return Err(super::stop());
        }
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
