//! Strict, read-only AAF reader that emits an interchange [`Plan`]. Pure Rust over `cfb`.
//!
//! Reads the AAF structured-storage object model directly (properties streams, strong
//! reference vectors/sets and dictionary weak references) for a deliberately small subset:
//! one CompositionMob whose timeline slots hold Sequences of SourceClip and Filler, resolved
//! through MasterMobs to SourceMobs with a WAVE or PCM descriptor and one external NetworkLocator.
//! Anything else in an audio slot aborts instead of producing a misleading montage.
//!
//! [`read_turnover_from`] is a second, more permissive reader (craft-libs' turnover reader) that
//! the engine tries first. For linked PCM and OP-Atom MXF edits it bypasses clip gain, pan and
//! inserts, turns dissolves into hard cuts at their cut points and keeps selected silence, and
//! says so in a per-track warning; only when it refuses a file does [`read_aaf`] get a turn.
//!
//! No filesystem access happens here: the caller passes the opened AAF and a [`MediaResolver`]
//! that turns a decoded locator path into checked media properties.
//!
//! # Provenance
//! Written for SoundCraft. The storage layout (properties streams, reference indexes, the
//! referenced-properties table), the class and property identifiers and the MobID text form
//! were learned by reading pyaaf2 (MIT, Mark Reid); no pyaaf2 code was copied. The reader was
//! checked against plans from a pyaaf2 prototype on the synthetic fixture, edited variants of
//! it and a real session export. No code from the AAF SDK (AAF SDK Public Source License) or
//! any GPL/LGPL/MPL project was read or copied.
//!
//! # Untrusted input
//! The AAF is hostile input. Every walk is bounded:
//! - structured storage (FAT, mini FAT, DIFAT and directory chains, directory tree) is parsed by
//!   `cfb`, which opens in its permissive mode: a sector pointed to twice is repaired (the
//!   second pointer ends its chain) and a FAT longer than the file is truncated, while a chain
//!   that returns to its start and a loop in the directory tree are rejected; we additionally
//!   cap the directory at [`MAX_DIRECTORY_ENTRIES`], and the walks below stay bounded whatever
//!   the repaired chains hold;
//! - each stream we read is capped at 32 MiB, so no property or index can exceed it; the object
//!   cache retains at most 128 MiB of property streams and shares payloads when objects are cloned;
//! - collections (mobs, slots, components, set/vector entries) are capped at [`MAX_ITEMS`], reject
//!   duplicate local references, and retain at most `4 * MAX_ITEMS` distinct objects. Repeated
//!   traversal uses the cache. Mob-to-mob source chains are capped at 32 links with cycle detection.
//!   Object lookups are iterative except that source chain, so recursion depth is bounded by it;
//! - locator URLs are data: only local `file:` or scheme-less paths, never `..`, and a relative
//!   locator resolves under the AAF's folder (see `locator_path`). A file that cannot be found
//!   is reported and its edits skipped; it does not abort the import.
//!
//! These caps are [`read_aaf`]'s. [`read_turnover_from`] parses with craft-libs' own bounds:
//! at most 400,000 directory entries, 32 MiB per stream and 100,000 audio components, with the
//! file length measured once on open and no read past it. Its mob walk is bounded by the
//! directory cap. The locator rules above apply to both readers, as both resolve through
//! `locator_path` and the caller's [`MediaResolver`].
use crate::{ImportClip, ImportError, ImportTrack, LevelPoint, Media, Plan, Rational, TimecodeRate, level};
use craft_aaf::aaf::linked_audio::{AudioFileDescriptor, DescriptorFieldError, DescriptorKind, DescriptorProperty};
use craft_aaf::aaf::properties::{Properties, Property, PropertyError};
use craft_aaf::aaf::turnover;
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    rc::Rc,
};

type Result<T> = std::result::Result<T, ImportError>;
fn fail(s: impl Into<String>) -> ImportError {
    ImportError(s.into())
}

fn no_audio_sources<'a>(mut paths: impl Iterator<Item = &'a str>) -> ImportError {
    let Some(first) = paths.next() else {
        return fail("AAF composition contains no audio sources to import");
    };
    let mut message = format!("Missing media: none of the referenced files were found: {first}");
    for path in paths {
        message.push_str(", ");
        message.push_str(path);
    }
    fail(message)
}

/// Upper bound on mobs, slots, components and collection entries.
pub const MAX_ITEMS: usize = 100_000;
/// Upper bound on structured-storage directory entries (storages and streams).
pub const MAX_DIRECTORY_ENTRIES: usize = 4 * MAX_ITEMS;
const MAX_STREAM_BYTES: u64 = 32 * 1024 * 1024;
/// Aggregate bound on property streams retained by the object cache.
const MAX_PROPERTY_BYTES: usize = 128 * 1024 * 1024;
const MAX_SOURCE_DEPTH: usize = 32;

const CLASS_COMPOSITION_MOB: &str = "0d010101-0101-3500-060e-2b3402060101";
const CLASS_MASTER_MOB: &str = "0d010101-0101-3600-060e-2b3402060101";
const CLASS_SOURCE_MOB: &str = "0d010101-0101-3700-060e-2b3402060101";
const CLASS_TIMELINE_SLOT: &str = "0d010101-0101-3b00-060e-2b3402060101";
const CLASS_SEQUENCE: &str = "0d010101-0101-0f00-060e-2b3402060101";
const CLASS_SOURCE_CLIP: &str = "0d010101-0101-1100-060e-2b3402060101";
const CLASS_FILLER: &str = "0d010101-0101-0900-060e-2b3402060101";
const CLASS_TIMECODE: &str = "0d010101-0101-1400-060e-2b3402060101";
const CLASS_TRANSITION: &str = "0d010101-0101-1700-060e-2b3402060101";
const CLASS_OPERATION_GROUP: &str = "0d010101-0101-0a00-060e-2b3402060101";
const CLASS_WAVE_DESCRIPTOR: &str = "0d010101-0101-2c00-060e-2b3402060101";

const PID_HEADER: u16 = 0x0002;
const PID_COMPONENT_DATADEF: u16 = 0x0201;
const PID_COMPONENT_LENGTH: u16 = 0x0202;
const PID_OPERATION: u16 = 0x0B01;
const PID_OPERATION_INPUTS: u16 = 0x0B02;
const PID_OPERATION_PARAMETERS: u16 = 0x0B03;
const PID_SEQUENCE_COMPONENTS: u16 = 0x1001;
const PID_CONTROL_VALUE: u16 = 0x1A02;
const PID_CONTROL_TIME: u16 = 0x1A03;
const PID_SOURCE_ID: u16 = 0x1101;
const PID_SOURCE_SLOT_ID: u16 = 0x1102;
const PID_START_TIME: u16 = 0x1201;
const PID_TIMECODE_START: u16 = 0x1501;
const PID_TIMECODE_FPS: u16 = 0x1502;
const PID_TIMECODE_DROP: u16 = 0x1503;
const PID_CONTENT_MOBS: u16 = 0x1901;
const PID_CONTENT_ESSENCE: u16 = 0x1902;
const PID_DEF_NAME: u16 = 0x1B02;
const PID_ESSENCE_MOB_ID: u16 = 0x2701;
const PID_DESCRIPTOR_LOCATORS: u16 = 0x2F01;
const PID_CONTAINER_FORMAT: u16 = 0x3004;
const PID_HEADER_CONTENT: u16 = 0x3B03;
const PID_AUDIO_SAMPLING_RATE: u16 = 0x3D03;
const PID_CHANNELS: u16 = 0x3D07;
const PID_URL_STRING: u16 = 0x4001;
const PID_MOB_ID: u16 = 0x4401;
const PID_MOB_NAME: u16 = 0x4402;
const PID_MOB_SLOTS: u16 = 0x4403;
const PID_SOURCE_MOB_DESCRIPTOR: u16 = 0x4701;
const PID_SLOT_ID: u16 = 0x4801;
const PID_SLOT_NAME: u16 = 0x4802;
const PID_SLOT_SEGMENT: u16 = 0x4803;
const PID_SLOT_PHYSICAL: u16 = 0x4804;
const PID_SLOT_EDIT_RATE: u16 = 0x4B01;
const PID_SLOT_ORIGIN: u16 = 0x4B02;
const PID_PARAMETER_DEFINITION: u16 = 0x4C01;
const PID_VARYING_INTERPOLATION: u16 = 0x4E01;
const PID_VARYING_POINTS: u16 = 0x4E02;
/// The Level parameter (e4962321-2267-11d3-8a4c-0050040ef7d2) in on-disk byte order: linear
/// gain, 1 for the source's own level.
const LEVEL_PARAMETER: [u8; 16] = [0x21, 0x23, 0x96, 0xe4, 0x67, 0x22, 0xd3, 0x11, 0x8a, 0x4c, 0x00, 0x50, 0x04, 0x0e, 0xf7, 0xd2];
/// Linear interpolation (5b6c85a4-0ede-11d3-80a9-006008143e6f), as a weak reference stores it.
const LINEAR_INTERPOLATION: [u8; 16] = [0xa4, 0x85, 0x6c, 0x5b, 0xde, 0x0e, 0xd3, 0x11, 0x80, 0xa9, 0x00, 0x60, 0x08, 0x14, 0x3e, 0x6f];
/// What comes before an indirect value that is a Rational: the little-endian mark and the
/// Rational type (03010100-0000-0000-060e-2b3401040101). Two 32-bit integers follow.
const INDIRECT_RATIONAL: [u8; 17] = [0x4c, 0x00, 0x01, 0x01, 0x03, 0, 0, 0, 0, 0x06, 0x0e, 0x2b, 0x34, 0x01, 0x04, 0x01, 0x01];

/// The Mono Audio Gain operation (9d2ea894-0968-11d3-8a38-0050040ef7d2), as a weak reference
/// names it.
const MONO_AUDIO_GAIN: [u8; 16] = [0x94, 0xa8, 0x2e, 0x9d, 0x68, 0x09, 0xd3, 0x11, 0x8a, 0x38, 0x00, 0x50, 0x04, 0x0e, 0xf7, 0xd2];
/// A timecode slot clocked at least this fast is clocked in samples, not frames.
const SLOWEST_SAMPLE_CLOCK: i128 = 8000;

/// The MXF container definition's AUID, in on-disk byte order.
const CONTAINER_MXF: [u8; 16] = [0x41, 0x41, 0x46, 0x4b, 0x0d, 0x00, 0x4f, 0x4d, 0x06, 0x0e, 0x2b, 0x34, 0x01, 0x01, 0x01, 0xff];

const SF_DATA: u16 = 0x82;
const SF_STRONG_REF: u16 = 0x22;
const SF_STRONG_VECTOR: u16 = 0x32;
const SF_STRONG_SET: u16 = 0x3A;
const SF_WEAK_REF: u16 = 0x02;

/// Media properties of one external source, checked by the caller.
#[derive(Debug, Clone)]
pub struct MediaInfo {
    /// Absolute, resolved path of the file that will be imported.
    pub path: String,
    /// The locator's path as the AAF gives it (decoded, not looked up) when the caller substituted
    /// another file (explicit relink).
    pub relinked_from: Option<String>,
    pub channels: u16,
    pub frames: u64,
    pub sample_rate: u32,
    /// True for a PCM AIFF header, regardless of the locator's extension.
    pub aiff: bool,
}

#[derive(Debug)]
pub enum MediaError {
    /// The (possibly relinked) file does not exist.
    Missing(String),
    Invalid(String),
}

/// Supplies checked properties for a locator. `locator` is the percent-decoded local path,
/// already joined to the AAF's folder when the URL was relative. Implementations decide how
/// to resolve, confine and relink it.
pub trait MediaResolver {
    fn resolve(&mut self, locator: &Path) -> std::result::Result<MediaInfo, MediaError>;

    /// Whether the host can convert this linked WAV or AIFF to `rate`. Omit it if it can't.
    fn converts(&self, wav: &Media, rate: u32) -> bool {
        let _ = (wav, rate);
        true
    }
}

pub struct AafOptions<'a> {
    /// Explicit CompositionMob MobID (`urn:smpte:umid:...`) when the file holds several.
    pub composition: Option<&'a str>,
    /// Folder of the AAF file, used for relative locators.
    pub base_dir: &'a Path,
    /// Session name when the composition has none (usually the AAF file stem).
    pub default_name: &'a str,
    /// The sample rate of the session the song goes into, when that has one already: the song gets
    /// it if one of its files has it.
    pub session_rate: Option<u32>,
}

/// Readable names for classes that commonly appear in rejected structures.
const CLASS_NAMES: &[(&str, &str)] = &[
    (CLASS_COMPOSITION_MOB, "CompositionMob"),
    (CLASS_MASTER_MOB, "MasterMob"),
    (CLASS_SOURCE_MOB, "SourceMob"),
    (CLASS_TIMELINE_SLOT, "TimelineMobSlot"),
    (CLASS_SEQUENCE, "Sequence"),
    (CLASS_SOURCE_CLIP, "SourceClip"),
    (CLASS_FILLER, "Filler"),
    (CLASS_TIMECODE, "Timecode"),
    (CLASS_TRANSITION, "Transition"),
    (CLASS_WAVE_DESCRIPTOR, "WAVEDescriptor"),
    (CLASS_OPERATION_GROUP, "OperationGroup"),
    ("0d010101-0101-0e00-060e-2b3402060101", "Selector"),
    ("0d010101-0101-0b00-060e-2b3402060101", "NestedScope"),
    ("0d010101-0101-0d00-060e-2b3402060101", "ScopeReference"),
    ("0d010101-0101-0500-060e-2b3402060101", "EssenceGroup"),
    ("0d010101-0101-0c00-060e-2b3402060101", "Pulldown"),
    ("0d010101-0101-0400-060e-2b3402060101", "EdgeCode"),
    ("0d010101-0101-0600-060e-2b3402060101", "Event"),
    ("0d010101-0101-0800-060e-2b3402060101", "CommentMarker"),
    ("0d010101-0101-2e00-060e-2b3402060101", "TapeDescriptor"),
    ("0d010101-0101-4800-060e-2b3402060101", "PCMDescriptor"),
    ("0d010101-0101-2600-060e-2b3402060101", "AIFCDescriptor"),
    ("0d010101-0101-4400-060e-2b3402060101", "MultipleDescriptor"),
    ("0d010101-0101-4a00-060e-2b3402060101", "ImportDescriptor"),
    ("0d010101-0101-3900-060e-2b3402060101", "EventMobSlot"),
    ("0d010101-0101-3a00-060e-2b3402060101", "StaticMobSlot"),
];

// ---------------------------------------------------------------------------------------------
// Exact rational arithmetic (Python Fraction semantics within i128).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Q {
    n: i128,
    d: i128,
}
fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}
impl Q {
    fn new(n: i128, d: i128) -> Result<Q> {
        if d == 0 {
            return Err(fail("zero denominator"));
        }
        let (n, d) = if d < 0 { (n.checked_neg(), d.checked_neg()) } else { (Some(n), Some(d)) };
        let (n, d) = n.zip(d).ok_or_else(|| fail("rational overflow"))?;
        let g = gcd(n, d).max(1);
        Ok(Q { n: n / g, d: d / g })
    }
    fn int(n: i64) -> Q {
        Q { n: i128::from(n), d: 1 }
    }
    fn add(self, o: Q) -> Result<Q> {
        let n = self.n.checked_mul(o.d).zip(o.n.checked_mul(self.d)).and_then(|(a, b)| a.checked_add(b));
        let d = self.d.checked_mul(o.d);
        Q::new(n.ok_or_else(|| fail("rational overflow"))?, d.ok_or_else(|| fail("rational overflow"))?)
    }
    fn div(self, o: Q) -> Result<Q> {
        let n = self.n.checked_mul(o.d);
        let d = self.d.checked_mul(o.n);
        Q::new(n.ok_or_else(|| fail("rational overflow"))?, d.ok_or_else(|| fail("rational overflow"))?)
    }
    fn lt(self, o: Q) -> bool {
        // Denominators are positive after normalisation; overflow compares as "not less".
        match (self.n.checked_mul(o.d), o.n.checked_mul(self.d)) {
            (Some(a), Some(b)) => a < b,
            _ => false,
        }
    }
    /// Python `round()`: nearest integer, ties to even.
    fn round_half_even(self) -> i128 {
        let floor = self.n.div_euclid(self.d);
        let twice = (self.n - floor * self.d) * 2;
        if twice < self.d || (twice == self.d && floor % 2 == 0) { floor } else { floor + 1 }
    }
    fn plan(self) -> Result<Rational> {
        Ok(Rational(i64::try_from(self.n).map_err(|_| fail("time overflow"))?, i64::try_from(self.d).map_err(|_| fail("time overflow"))?))
    }
}

// ---------------------------------------------------------------------------------------------
// Structured storage object model.

#[derive(Debug, Clone)]
struct Obj {
    path: String,
    class: String,
    /// The class AUID in on-disk byte order, as the shared descriptor view classifies it.
    auid: [u8; 16],
    // Cached objects are cloned along source and dictionary walks; share their property payload.
    props: Rc<HashMap<u16, (u16, Vec<u8>)>>,
}

impl Obj {
    fn data(&self, pid: u16) -> Option<&[u8]> {
        self.props.get(&pid).filter(|(form, _)| *form == SF_DATA).map(|(_, d)| d.as_slice())
    }
    fn has(&self, pid: u16) -> bool {
        self.props.contains_key(&pid)
    }
    fn bytes<const N: usize>(&self, pid: u16, what: &str) -> Result<[u8; N]> {
        self.data(pid).and_then(|d| d.get(..N)).and_then(|d| d.try_into().ok()).ok_or_else(|| fail(format!("missing or short {what}")))
    }
    fn u32(&self, pid: u16, what: &str) -> Result<u32> {
        self.bytes::<4>(pid, what).map(u32::from_le_bytes)
    }
    fn i64(&self, pid: u16, what: &str) -> Result<i64> {
        self.bytes::<8>(pid, what).map(i64::from_le_bytes)
    }
    fn opt_u32(&self, pid: u16, what: &str) -> Result<Option<u32>> {
        if self.has(pid) { self.u32(pid, what).map(Some) } else { Ok(None) }
    }
    fn rational(&self, pid: u16, what: &str) -> Result<Q> {
        let b = self.bytes::<8>(pid, what)?;
        let n = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let d = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        Q::new(i128::from(n), i128::from(d))
    }
    /// Optional string; absent or empty reads as `None` like a falsy Python name.
    fn string(&self, pid: u16) -> Option<String> {
        self.data(pid).map(utf16).filter(|s| !s.is_empty())
    }
    fn length(&self) -> Result<i64> {
        self.i64(PID_COMPONENT_LENGTH, "component Length")
    }
    fn is(&self, class: &str) -> bool {
        self.class == class
    }
    /// The shared typed view of a WAVE or PCM file descriptor (craft-libs#3180); `None` for any
    /// other class.
    fn audio_descriptor<'a>(&'a self) -> Option<AudioFileDescriptor<impl Fn(u16) -> DescriptorProperty<'a> + 'a>> {
        let kind = DescriptorKind::from_auid_le(self.auid)?;
        Some(AudioFileDescriptor::new(kind, move |pid| match self.props.get(&pid) {
            None => DescriptorProperty::Missing,
            Some((form, data)) if *form == SF_DATA => DescriptorProperty::Data(data),
            Some(_) => DescriptorProperty::OtherForm,
        }))
    }
    /// Class name for messages; unknown (extension) classes print their AUID.
    fn kind(&self) -> &str {
        CLASS_NAMES.iter().find(|(id, _)| *id == self.class).map_or(self.class.as_str(), |(_, n)| n)
    }
}

fn utf16(d: &[u8]) -> String {
    let units: Vec<u16> = d.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units)
}

fn read_u16(d: &[u8], at: usize) -> Result<u16> {
    d.get(at..at + 2).and_then(|b| b.try_into().ok()).map(u16::from_le_bytes).ok_or_else(|| fail("truncated AAF structure"))
}
fn read_u32(d: &[u8], at: usize) -> Result<u32> {
    d.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).ok_or_else(|| fail("truncated AAF structure"))
}

fn property_error(path: &str, e: PropertyError) -> ImportError {
    match e {
        PropertyError::UnsupportedByteOrder => fail("unsupported AAF byte order"),
        PropertyError::ShortHeader | PropertyError::TruncatedIndex => fail("truncated AAF structure"),
        PropertyError::TruncatedValue => fail(format!("{path}: truncated properties")),
    }
}

fn descriptor_error(field: &str, e: DescriptorFieldError) -> ImportError {
    match e {
        DescriptorFieldError::Missing | DescriptorFieldError::Truncated => fail(format!("missing or short descriptor {field}")),
        DescriptorFieldError::OtherForm => fail(format!("descriptor {field} is not a data property")),
    }
}

fn property_total(current: usize, additional: usize) -> Result<usize> {
    current.checked_add(additional).filter(|total| *total <= MAX_PROPERTY_BYTES).ok_or_else(|| fail("AAF retained property data exceeds 128 MiB"))
}

/// The `urn:smpte:umid:` text [`AafOptions::composition`] matches, for a MobID written as its 32
/// bytes in 64 hexadecimal digits (the form `craft-aaf` reports); `None` if `hex` isn't that.
pub fn mob_urn_from_hex(hex: &str) -> Option<String> {
    // `from_str_radix` also takes a sign, so check the digits first.
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut b = [0u8; 32];
    for (i, byte) in b.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(mob_urn(&b))
}

/// `urn:smpte:umid:` text identical to pyaaf2 and Pro Tools' MobID notation.
fn mob_urn(b: &[u8; 32]) -> String {
    let label: String = b[..12].chunks(4).map(|c| c.iter().map(|x| format!("{x:02x}")).collect::<String>()).collect::<Vec<_>>().join(".");
    let head = format!("urn:smpte:umid:{label}.{:02x}{:02x}{:02x}{:02x}", b[12], b[13], b[14], b[15]);
    let data1 = u32::from_le_bytes([b[16], b[17], b[18], b[19]]);
    let data2 = u16::from_le_bytes([b[20], b[21]]);
    let data3 = u16::from_le_bytes([b[22], b[23]]);
    let d4 = &b[24..32];
    let d4a = format!("{:02x}{:02x}{:02x}{:02x}", d4[0], d4[1], d4[2], d4[3]);
    let d4b = format!("{:02x}{:02x}{:02x}{:02x}", d4[4], d4[5], d4[6], d4[7]);
    // Material numbers stored half swapped (an SMPTE label in Data4) print label-first.
    if b[11] == 0 && d4[..6] == [0x06, 0x0e, 0x2b, 0x34, 0x7f, 0x7f] {
        format!("{head}.{d4a}.{d4b}.{data1:08x}.{data2:04x}{data3:04x}")
    } else {
        format!("{head}.{data1:08x}.{data2:04x}{data3:04x}.{d4a}.{d4b}")
    }
}

struct Store<F> {
    cfb: cfb::CompoundFile<F>,
    objects: HashMap<String, Obj>,
    property_bytes: usize,
    weakrefs: Vec<Vec<u16>>,
    datadefs: HashMap<Vec<u8>, Option<String>>,
}

impl<F: Read + Seek> Store<F> {
    fn open(file: F) -> Result<Self> {
        let cfb = cfb::CompoundFile::open(file).map_err(|e| fail(format!("not an AAF structured-storage file: {e}")))?;
        if cfb.walk().take(MAX_DIRECTORY_ENTRIES + 1).count() > MAX_DIRECTORY_ENTRIES {
            return Err(fail("AAF directory has too many entries"));
        }
        let mut s = Store { cfb, objects: HashMap::new(), property_bytes: 0, weakrefs: Vec::new(), datadefs: HashMap::new() };
        s.weakrefs = s.read_weakref_table()?;
        Ok(s)
    }

    fn stream(&mut self, path: &str) -> Result<Option<Vec<u8>>> {
        if !self.cfb.is_stream(path) {
            return Ok(None);
        }
        let s = self.cfb.open_stream(path).map_err(|e| fail(format!("{path}: {e}")))?;
        let mut out = Vec::new();
        s.take(MAX_STREAM_BYTES + 1).read_to_end(&mut out).map_err(|e| fail(format!("{path}: {e}")))?;
        if out.len() as u64 > MAX_STREAM_BYTES {
            return Err(fail(format!("{path}: AAF stream exceeds 32 MiB")));
        }
        Ok(Some(out))
    }

    fn read_weakref_table(&mut self) -> Result<Vec<Vec<u16>>> {
        let Some(d) = self.stream("/referenced properties")? else { return Ok(Vec::new()) };
        if d.first() != Some(&0x4c) {
            return Err(fail("unsupported AAF byte order"));
        }
        let paths = usize::from(read_u16(&d, 1)?);
        let pids = read_u32(&d, 3)? as usize;
        if pids > MAX_ITEMS {
            return Err(fail("referenced property table too large"));
        }
        let mut table = Vec::new();
        let mut path = Vec::new();
        for i in 0..pids {
            match read_u16(&d, 7 + 2 * i)? {
                0 => table.push(std::mem::take(&mut path)),
                pid => path.push(pid),
            }
        }
        if table.len() != paths {
            return Err(fail("inconsistent referenced property table"));
        }
        Ok(table)
    }

    fn charge_properties(&mut self, additional: usize) -> Result<()> {
        self.property_bytes = property_total(self.property_bytes, additional)?;
        Ok(())
    }

    fn object(&mut self, path: &str) -> Result<Obj> {
        // Repeated traversal must not read or copy the same property payload again.
        if let Some(object) = self.objects.get(path) {
            return Ok(object.clone());
        }
        if self.objects.len() >= 4 * MAX_ITEMS {
            return Err(fail("too many AAF objects"));
        }
        let entry = self.cfb.entry(path).map_err(|e| fail(format!("{path}: {e}")))?;
        if !entry.is_storage() {
            return Err(fail(format!("{path}: not an AAF object")));
        }
        let class = entry.clsid().to_string();
        let auid = entry.clsid().to_bytes_le();
        let props_path = if path == "/" { "/properties".to_string() } else { format!("{path}/properties") };
        let d = self.stream(&props_path)?.ok_or_else(|| fail(format!("{path}: missing properties")))?;
        if d.first() != Some(&0x4c) {
            return Err(fail("unsupported AAF byte order"));
        }
        // Shared wire framing (craft-libs#3068); duplicates, budgets and messages stay ours.
        let records = Properties::new(&d).map_err(|e| property_error(path, e))?;
        // Validate and charge the complete object before copying any property values.
        for record in records.clone() {
            record.map_err(|e| property_error(path, e))?;
        }
        let additional =
            d.len().checked_add(path.len()).and_then(|n| n.checked_add(class.len())).ok_or_else(|| fail("AAF property size overflow"))?;
        self.charge_properties(additional)?;

        let mut props = HashMap::new();
        for record in records {
            let Property { id, form, payload } = record.map_err(|e| property_error(path, e))?;
            props.insert(id, (form, payload.to_vec()));
        }
        let object = Obj { path: path.to_string(), class, auid, props: Rc::new(props) };
        self.objects.insert(path.to_string(), object.clone());
        Ok(object)
    }

    fn child_path(parent: &Obj, name: &str) -> String {
        if parent.path == "/" { format!("/{name}") } else { format!("{}/{name}", parent.path) }
    }

    fn reference(parent: &Obj, pid: u16, form: u16) -> Option<String> {
        parent.props.get(&pid).filter(|(f, _)| *f == form).map(|(_, d)| utf16(d))
    }

    fn strong(&mut self, parent: &Obj, pid: u16, what: &str) -> Result<Obj> {
        let name = Self::reference(parent, pid, SF_STRONG_REF).ok_or_else(|| fail(format!("missing {what}")))?;
        self.object(&Self::child_path(parent, &name))
    }

    fn opt_strong(&mut self, parent: &Obj, pid: u16, what: &str) -> Result<Option<Obj>> {
        if parent.has(pid) { self.strong(parent, pid, what).map(Some) } else { Ok(None) }
    }

    /// Strong reference vector, in stored order. Absent optional vectors read as empty.
    fn vector(&mut self, parent: &Obj, pid: u16, what: &str, required: bool) -> Result<Vec<Obj>> {
        let Some(name) = Self::reference(parent, pid, SF_STRONG_VECTOR) else {
            return if required { Err(fail(format!("missing {what}"))) } else { Ok(Vec::new()) };
        };
        let index = self.stream(&Self::child_path(parent, &format!("{name} index")))?.ok_or_else(|| fail(format!("missing {what} index")))?;
        let count = read_u32(&index, 0)? as usize;
        if count > MAX_ITEMS {
            return Err(fail(format!("too many {what}")));
        }
        let mut seen = HashSet::new();
        let mut objects = Vec::new();
        for i in 0..count {
            let key = read_u32(&index, 12 + 4 * i)?;
            if !seen.insert(key) {
                return Err(fail(format!("duplicate local reference in {what}")));
            }
            objects.push(self.object(&Self::child_path(parent, &format!("{name}{{{key:x}}}")))?);
        }
        Ok(objects)
    }

    /// How many objects a strong reference vector holds, without reading them; `None` when the
    /// property is absent.
    fn vector_len(&mut self, parent: &Obj, pid: u16, what: &str) -> Result<Option<usize>> {
        let Some(name) = Self::reference(parent, pid, SF_STRONG_VECTOR) else { return Ok(None) };
        let index = self.stream(&Self::child_path(parent, &format!("{name} index")))?.ok_or_else(|| fail(format!("missing {what} index")))?;
        Ok(Some(read_u32(&index, 0)? as usize))
    }

    /// Strong reference set: (key bytes, child storage path) in stored order.
    fn set_entries(&mut self, parent: &Obj, pid: u16, what: &str) -> Result<Vec<(Vec<u8>, String)>> {
        let Some(name) = Self::reference(parent, pid, SF_STRONG_SET) else { return Ok(Vec::new()) };
        let index = self.stream(&Self::child_path(parent, &format!("{name} index")))?.ok_or_else(|| fail(format!("missing {what} index")))?;
        let count = read_u32(&index, 0)? as usize;
        let key_size = usize::from(*index.get(14).ok_or_else(|| fail(format!("truncated {what} index")))?);
        if count > MAX_ITEMS || !matches!(key_size, 16 | 32) {
            return Err(fail(format!("unsupported {what} index")));
        }
        let entry = 8 + key_size;
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for i in 0..count {
            let at = 15 + entry * i;
            let local = read_u32(&index, at)?;
            if !seen.insert(local) {
                return Err(fail(format!("duplicate local reference in {what}")));
            }
            let key = index.get(at + 8..at + 8 + key_size).ok_or_else(|| fail(format!("truncated {what} index")))?.to_vec();
            entries.push((key, Self::child_path(parent, &format!("{name}{{{local:x}}}"))));
        }
        Ok(entries)
    }

    fn set(&mut self, parent: &Obj, pid: u16, what: &str) -> Result<Vec<Obj>> {
        let entries = self.set_entries(parent, pid, what)?;
        entries.into_iter().map(|(_, path)| self.object(&path)).collect()
    }

    /// Short name of a component's data definition (`DataDef_` prefix removed), as pyaaf2's
    /// `media_kind`. Resolved through the file's referenced-property table, not built-ins.
    fn media_kind(&mut self, root: &Obj, component: &Obj) -> Result<Option<String>> {
        let Some((form, d)) = component.props.get(&PID_COMPONENT_DATADEF) else { return Ok(None) };
        if *form != SF_WEAK_REF {
            return Err(fail("unsupported DataDefinition reference"));
        }
        let index = usize::from(read_u16(d, 0)?);
        let size = usize::from(*d.get(4).ok_or_else(|| fail("truncated DataDefinition reference"))?);
        let key = d.get(5..5 + size).ok_or_else(|| fail("truncated DataDefinition reference"))?.to_vec();
        if let Some(name) = self.datadefs.get(&key) {
            return Ok(name.clone());
        }
        let path = self.weakrefs.get(index).cloned().ok_or_else(|| fail("unknown DataDefinition reference"))?;
        let (last, walk) = path.split_last().ok_or_else(|| fail("empty weak reference path"))?;
        let mut owner = root.clone();
        for pid in walk {
            owner = self.strong(&owner, *pid, "weak reference owner")?;
        }
        let target = self.set_entries(&owner, *last, "data definitions")?.into_iter().find(|(k, _)| *k == key).map(|(_, p)| p);
        let path = target.ok_or_else(|| fail("DataDefinition not found in dictionary"))?;
        let name = self.object(&path)?.string(PID_DEF_NAME).map(|n| n.replace("DataDef_", "").replace("ContainerDef_", ""));
        self.datadefs.insert(key, name.clone());
        Ok(name)
    }
}

// ---------------------------------------------------------------------------------------------
// Plan construction (same rules and messages as the original pyaaf2 adapter).

/// What the gain effect around an edit says of its level.
enum EditLevel {
    /// Nothing: the edit plays at its source's level.
    Source,
    /// A level envelope: (position in the edit, in its units; gain).
    Envelope(Vec<(Q, f64)>),
    /// A level this reader does not carry, or can't read.
    LeftOut,
}

/// What became of the level envelopes of a composition, for its notes.
#[derive(Default)]
struct Levels {
    /// Edits whose envelope is one level throughout, which became the clip's gain.
    flat: usize,
    /// Edits whose envelope became a gain line.
    lines: usize,
    /// Their control points as read, and the points of the lines.
    read: usize,
    set: usize,
    /// Edits whose line is only close to the envelope, and those whose envelope moves too much for one.
    coarse: usize,
    too_detailed: usize,
    /// Edits with a point above the gain line's range. Its lower end is silence, which Logic Pro writes a little below it
    /// (-144.2 dB), so a point down there is not a level that changed.
    limited: usize,
    /// Edits with a level that is not carried.
    left_out: usize,
}

impl Levels {
    /// The gain line of an edit in `track` from its level. The edit begins at `start` on the timeline, in units of edit
    /// rate `rr`, and plays a recording at `hz`.
    fn line(&mut self, level: EditLevel, start: i64, rr: Q, hz: u32) -> Result<Vec<LevelPoint>> {
        let points = match level {
            EditLevel::Source => return Ok(Vec::new()),
            EditLevel::LeftOut => {
                self.left_out += 1;
                return Ok(Vec::new());
            }
            EditLevel::Envelope(points) => points,
        };
        // Each point is rounded where it lies on the timeline, as the ends of the edit are, so that none falls off the clip.
        let sample = |at: Q| Q::int(start).add(at)?.div(rr).and_then(|at| crate::sample(at.n, at.d, at.d / 2, hz));
        let begins = sample(Q::int(0))?;
        let mut line: Vec<(i64, f64)> = Vec::with_capacity(points.len());
        for (i, &(time, gain)) in points.iter().enumerate() {
            let at = sample(time)? - begins;
            // The order is the file's, not the samples': points that round to one sample can still be out of order.
            let unordered = i.checked_sub(1).and_then(|before| points.get(before)).is_some_and(|(before, _)| time.lt(*before));
            if unordered || line.last().is_some_and(|(before, _)| at < *before) {
                self.left_out += 1;
                return Ok(Vec::new());
            }
            line.push((at, gain));
        }
        let Some(drawn) = level::draw(line.iter().copied(), true, &mut 0) else {
            self.too_detailed += 1;
            return Ok(Vec::new());
        };
        self.coarse += usize::from(drawn.coarse);
        self.limited += usize::from(points.iter().any(|(_, gain)| *gain > 1.0 && level::decibels(*gain).1));
        let point = |(at, db): (i64, f64)| Ok(LevelPoint { at: Q::new(i128::from(at), i128::from(hz))?.plan()?, db: db as f32 });
        let line: Vec<LevelPoint> = drawn.line.into_iter().map(point).collect::<Result<_>>()?;
        if crate::one_level(&line).is_some() {
            self.flat += 1;
        } else {
            self.lines += 1;
            self.read += points.len();
            self.set += line.len();
        }
        Ok(line)
    }

    fn notes(&self, warnings: &mut Vec<String>) {
        if self.lines > 0 {
            warnings.push(format!(
                "Level envelopes became clip gain lines on {} edit(s) (Logic Pro writes volume automation this way): {} control points read, {} set.",
                self.lines, self.read, self.set
            ));
        }
        if self.flat > 0 {
            warnings.push(format!("Level envelopes at one level throughout became the clip's gain on {} edit(s).", self.flat));
        }
        if self.coarse > 0 {
            warnings.push(format!(
                "Very detailed level envelopes are simplified, to within about {} dB, on {} edit(s).",
                level::COARSE_DB,
                self.coarse
            ));
        }
        if self.too_detailed > 0 {
            warnings.push(format!(
                "Level envelopes that move too much for a clip gain line are not transferred: {} edit(s) play at their source level.",
                self.too_detailed
            ));
        }
        if self.limited > 0 {
            warnings.push(format!("Levels above the gain line's range (+{} dB) were limited to it on {} edit(s).", level::MAX_DB, self.limited));
        }
        if self.left_out > 0 {
            warnings.push(format!(
                "Clip levels are not transferred: {} edit(s) carry a level that can't be read or is not a linear envelope of the Level parameter, and play at their source level.",
                self.left_out
            ));
        }
    }
}

/// The identifier a weak reference property names (a definition's AUID), if `pid` is one.
fn weak_key(obj: &Obj, pid: u16) -> Option<&[u8]> {
    let (form, d) = obj.props.get(&pid)?;
    if *form != SF_WEAK_REF {
        return None;
    }
    let size = usize::from(*d.get(4)?);
    d.get(5..5 + size)
}

fn rate(slot: &Obj) -> Result<Q> {
    if !slot.is(CLASS_TIMELINE_SLOT) || slot.i64(PID_SLOT_ORIGIN, "slot Origin")? != 0 {
        let id = slot.u32(PID_SLOT_ID, "SlotID").map(|i| i.to_string()).unwrap_or_default();
        return Err(fail(format!("Unsupported slot/origin: {} {id}", slot.kind())));
    }
    let r = slot.rational(PID_SLOT_EDIT_RATE, "slot EditRate")?;
    if r.n <= 0 {
        return Err(fail("Edit rate must be positive"));
    }
    Ok(r)
}

/// Local path from a NetworkLocator URL (`file:` or scheme-less), percent-decoded. A file on a server
/// (`file://server/share/a.wav`) gives its path without the server, which is never contacted: the file
/// is then looked for by its name, like one from another computer's disk.
fn locator_path(url: &str, base: &Path) -> Result<PathBuf> {
    let mut rest = url;
    let mut scheme = String::new();
    if let Some(i) = url.find(':') {
        let s = &url[..i];
        if s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
            scheme = s.to_ascii_lowercase();
            rest = &url[i + 1..];
        }
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = &after[..end];
        rest = &after[end..];
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    if !matches!(scheme.as_str(), "" | "file") || (scheme.is_empty() && !netloc.is_empty()) {
        return Err(fail(format!("Unsupported non-local locator: {url}")));
    }
    if !query.is_empty() || !fragment.is_empty() {
        return Err(fail(format!("Locator must escape special characters: {url}")));
    }
    let decoded = percent_decode(path);
    if decoded.ends_with(['/', '\\']) {
        return Err(fail(format!("Locator does not name a file: {url}")));
    }
    if decoded.contains('\0') {
        return Err(fail(format!("Locator contains a NUL byte: {url}")));
    }
    let p = PathBuf::from(decoded);
    // The locator is data: it may name a file, never walk the filesystem. `..` is refused
    // anywhere (also inside absolute paths), so a relative locator stays under `base`.
    use std::path::Component;
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(fail(format!("Locator must not contain `..`: {url}")));
    }
    if !matches!(p.components().next_back(), Some(Component::Normal(_))) {
        return Err(fail(format!("Locator does not name a file: {url}")));
    }
    // A rooted locator is a full path on the exporting machine. On Windows `/Users/me/a.wav` and
    // `/C:/me/a.wav` have a root but no drive prefix, so `is_absolute` is false there; they are still
    // full paths and must not be read as relative ones. On Unix `has_root` equals `is_absolute`.
    if p.has_root() {
        return Ok(p);
    }
    // A relative locator may only hold plain names (no drive prefix or root on Windows).
    if !p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(fail(format!("Relative locator escapes the AAF folder: {url}")));
    }
    Ok(base.join(p))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b[i], hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Builder<'a, F> {
    store: Store<F>,
    root: Obj,
    mobs: HashMap<String, Obj>,
    embedded: Vec<String>,
    options: &'a AafOptions<'a>,
    media: &'a mut dyn MediaResolver,
    sources: Vec<Media>,
    /// Sources whose file could not be found, with the number of edits left out because of them.
    missing: Vec<MissingMedia>,
    warnings: Vec<String>,
}

struct MissingMedia {
    key: String,
    path: String,
    url: String,
    edits: usize,
}

impl<F: Read + Seek> Builder<'_, F> {
    fn slot_of(&mut self, mob: &Obj, slot_id: u32) -> Result<Option<Obj>> {
        for slot in self.store.vector(mob, PID_MOB_SLOTS, "mob slots", true)? {
            if slot.u32(PID_SLOT_ID, "SlotID")? == slot_id {
                return Ok(Some(slot));
            }
        }
        Ok(None)
    }

    fn slot_length(&mut self, slot: &Obj) -> Result<i64> {
        let seg = self.store.strong(slot, PID_SLOT_SEGMENT, "slot Segment")?;
        if !seg.is(CLASS_SEQUENCE) {
            return seg.length();
        }
        let mut total = 0i64;
        for c in self.store.vector(&seg, PID_SEQUENCE_COMPONENTS, "sequence components", true)? {
            let l = c.length()?;
            total = if c.is(CLASS_TRANSITION) { total.checked_sub(l) } else { total.checked_add(l) }.ok_or_else(|| fail("length overflow"))?;
        }
        Ok(total)
    }

    /// Follows a SourceClip to its file SourceMob. Returns (source key, mob, offset seconds).
    fn resolve(&mut self, clip: &Obj, incoming: Q, mut offset: Q, seen: &mut Vec<(String, u32)>) -> Result<(String, Q)> {
        if !clip.is(CLASS_SOURCE_CLIP) {
            return Err(fail(format!("Unsupported source chain component: {}", clip.kind())));
        }
        let id = clip.bytes::<32>(PID_SOURCE_ID, "SourceID").ok();
        let slot_id = clip.u32(PID_SOURCE_SLOT_ID, "SourceMobSlotID")?;
        let urn = id.filter(|b| b.iter().any(|x| *x != 0)).map(|b| mob_urn(&b));
        let mob = urn.as_ref().and_then(|u| self.mobs.get(u)).cloned();
        let Some(mob) = mob else {
            return Err(fail(format!("Unresolved SourceClip MobID/slot: {}/{slot_id}", urn.unwrap_or_default())));
        };
        let key_urn = urn.unwrap_or_default();
        let slot = self.slot_of(&mob, slot_id)?.ok_or_else(|| fail(format!("Unresolved SourceClip MobID/slot: {key_urn}/{slot_id}")))?;
        if seen.contains(&(key_urn.clone(), slot_id)) || seen.len() >= MAX_SOURCE_DEPTH {
            return Err(fail("Cyclic or too deep source chain"));
        }
        let rr = rate(&slot)?;
        let start = clip.i64(PID_START_TIME, "SourceClip StartTime")?;
        offset = offset.add(Q::int(start).div(rr)?)?;
        let name = mob.string(PID_MOB_NAME);
        if mob.is(CLASS_SOURCE_MOB) && self.embedded.contains(&key_urn) {
            return Err(fail(format!("Embedded essence unsupported: {}", name.unwrap_or_default())));
        }
        if mob.is(CLASS_SOURCE_MOB) {
            let desc = self.store.opt_strong(&mob, PID_SOURCE_MOB_DESCRIPTOR, "EssenceDescription")?;
            if let Some(desc) = desc.filter(|d| d.audio_descriptor().is_some()) {
                return self.file_source(&mob, &slot, &desc, key_urn, offset);
            }
        }
        if !mob.is(CLASS_MASTER_MOB) {
            return Err(fail(format!("Unsupported referenced mob/descriptor: {}", name.unwrap_or_default())));
        }
        let window_end = offset.add(Q::int(clip.length()?).div(incoming)?)?;
        let slot_end = Q::int(self.slot_length(&slot)?).div(rr)?;
        if offset.lt(Q::int(0)) || slot_end.lt(window_end) {
            return Err(fail(format!("SourceClip exceeds master slot: {}", name.unwrap_or_default())));
        }
        let mut segment = self.store.strong(&slot, PID_SLOT_SEGMENT, "slot Segment")?;
        // Logic Pro stores a master's one clip as a Sequence, between two empty Fillers.
        if segment.is(CLASS_SEQUENCE) {
            let mut clips = Vec::new();
            for part in self.store.vector(&segment, PID_SEQUENCE_COMPONENTS, "sequence components", true)? {
                if !(part.is(CLASS_FILLER) && part.length()? == 0) {
                    clips.push(part);
                }
            }
            if clips.len() == 1 {
                segment = clips.remove(0);
            }
        }
        if !segment.is(CLASS_SOURCE_CLIP) {
            return Err(fail(format!("Unsupported master segment: {}", segment.kind())));
        }
        seen.push((key_urn, slot_id));
        self.resolve(&segment, rr, offset, seen)
    }

    /// The clip of an edit. Logic Pro wraps every edit in a Mono Audio Gain effect on the one
    /// clip; that clip is returned, with what the effect says of its level. Any other effect is
    /// refused, as before.
    fn through_gain(&mut self, item: Obj, track: &str) -> Result<(Obj, EditLevel)> {
        if !item.is(CLASS_OPERATION_GROUP) {
            return Ok((item, EditLevel::Source));
        }
        let refused = || fail(format!("Unsupported component in {track}: {}", item.kind()));
        if weak_key(&item, PID_OPERATION) != Some(MONO_AUDIO_GAIN.as_slice()) {
            return Err(refused());
        }
        let mut inputs = self.store.vector(&item, PID_OPERATION_INPUTS, "operation inputs", true)?;
        if inputs.len() != 1 {
            return Err(refused());
        }
        let clip = inputs.remove(0);
        let length = item.length()?;
        if !clip.is(CLASS_SOURCE_CLIP) || clip.length()? != length {
            return Err(refused());
        }
        let mut level = EditLevel::Source;
        for parameter in self.store.set(&item, PID_OPERATION_PARAMETERS, "operation parameters")? {
            // An envelope without points is no level at all; a constant has no point list. A list that can't be read
            // is a level that is not carried, like one whose points can't be read.
            let points = self.store.vector_len(&parameter, PID_VARYING_POINTS, "control points").ok().flatten();
            if points == Some(0) {
                continue;
            }
            let of_level = parameter.data(PID_PARAMETER_DEFINITION) == Some(LEVEL_PARAMETER.as_slice());
            let linear = weak_key(&parameter, PID_VARYING_INTERPOLATION) == Some(LINEAR_INTERPOLATION.as_slice());
            level = match level {
                EditLevel::Source if points.is_some() && of_level && linear => {
                    self.envelope(&parameter, length).map_or(EditLevel::LeftOut, EditLevel::Envelope)
                }
                // A constant, another parameter, steps or a curve, or a second envelope: not read.
                _ => EditLevel::LeftOut,
            };
        }
        Ok((clip, level))
    }

    /// The control points of a linear level envelope over an edit `length` long: where in the edit (in
    /// its own units) and the gain there. `None` when one of them can't be read: the edit then
    /// imports without its level.
    fn envelope(&mut self, parameter: &Obj, length: i64) -> Option<Vec<(Q, f64)>> {
        let mut points = Vec::new();
        for point in self.store.vector(parameter, PID_VARYING_POINTS, "control points", true).ok()? {
            // Time runs from 0 at the start of the edit to 1 at its end.
            let time = point.rational(PID_CONTROL_TIME, "control point Time").ok()?;
            if time.n < 0 || time.n > time.d {
                return None;
            }
            let at = Q::new(time.n.checked_mul(i128::from(length))?, time.d).ok()?;
            let value = point.data(PID_CONTROL_VALUE)?.strip_prefix(INDIRECT_RATIONAL.as_slice())?;
            let [a, b, c, d, e, f, g, h] = *value.as_array()?;
            let (n, d) = (i32::from_le_bytes([a, b, c, d]), i32::from_le_bytes([e, f, g, h]));
            let gain = f64::from(n) / f64::from(d);
            if d == 0 || gain < 0.0 {
                return None;
            }
            points.push((at, gain));
        }
        Some(points)
    }

    fn file_source(&mut self, mob: &Obj, slot: &Obj, desc: &Obj, key: String, offset: Q) -> Result<(String, Q)> {
        // Full interleaved PCM only: selecting one physical channel needs a channel map. Track 1
        // of a mono file is the whole file (checked once the file is probed).
        let physical = slot.opt_u32(PID_SLOT_PHYSICAL, "PhysicalTrackNumber")?;
        if !matches!(physical, None | Some(0 | 1)) {
            return Err(fail("Physical channel selection / split stereo unsupported"));
        }
        // Each source file is located, probed and reported once, however many edits use it.
        if let Some(source) = self.sources.iter().find(|s| s.key == key) {
            if physical == Some(1) && source.channels != 1 {
                return Err(fail("Physical channel selection / split stereo unsupported"));
            }
            return Ok((key, offset));
        }
        if self.missing.iter().any(|m| m.key == key) {
            return Ok((key, offset));
        }
        let name = mob.string(PID_MOB_NAME);
        let locators = self.store.vector(desc, PID_DESCRIPTOR_LOCATORS, "locators", false)?;
        let urls: Vec<String> = locators.iter().map(|l| l.data(PID_URL_STRING).map(utf16).unwrap_or_default()).collect();
        let [url] = urls.as_slice() else {
            return Err(fail(format!("Expected one unambiguous audio locator: {}", name.unwrap_or_default())));
        };
        let locator = locator_path(url, self.options.base_dir)?;
        let info = match self.media.resolve(&locator) {
            Ok(info) => info,
            // Reported with the edits that need it; the rest of the composition still imports.
            Err(MediaError::Missing(path)) => {
                self.missing.push(MissingMedia { key: key.clone(), path, url: url.clone(), edits: 0 });
                return Ok((key, offset));
            }
            Err(MediaError::Invalid(m)) => return Err(fail(m)),
        };
        if let Some(from) = &info.relinked_from {
            self.warnings.push(format!("Relinked {from} -> {}", info.path));
        }
        if !matches!(info.channels, 1 | 2) {
            return Err(fail("Only mono/stereo PCM WAV or AIFF supported"));
        }
        let fields =
            desc.audio_descriptor().ok_or_else(|| fail(format!("Unsupported referenced mob/descriptor: {}", name.clone().unwrap_or_default())))?;
        let (num, den) = fields.sample_rate().map_err(|e| descriptor_error("SampleRate", e))?;
        if Q::new(i128::from(num), i128::from(den))? != Q::int(i64::from(info.sample_rate)) {
            return Err(fail(format!("Descriptor/file sample rates differ: {}", name.unwrap_or_default())));
        }
        if u64::try_from(fields.length().map_err(|e| descriptor_error("Length", e))?).ok() != Some(info.frames) {
            return Err(fail(format!("Descriptor/file lengths differ: {}", name.unwrap_or_default())));
        }
        if let Some(declared) = fields.pcm_channels().map_err(|e| descriptor_error("Channels", e))?
            && declared != u32::from(info.channels)
        {
            return Err(fail(format!("Descriptor/file channel counts differ: {}", name.unwrap_or_default())));
        }
        if physical == Some(1) && info.channels != 1 {
            return Err(fail("Physical channel selection / split stereo unsupported"));
        }
        let stem = Path::new(&info.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.sources.push(Media {
            file_reference: None,
            key: key.clone(),
            name: name.unwrap_or(stem),
            path: info.path,
            channels: info.channels,
            frames: info.frames,
            sample_rate: info.sample_rate,
            aiff: info.aiff,
            missing: false,
        });
        Ok((key, offset))
    }
}

/// Reads one composition of an AAF as an interchange plan. Fails on anything outside the
/// supported subset; no partial plan is returned. The one exception is media that cannot be
/// found: each missing file is listed in the plan's warnings and its edits are left out (the
/// timeline positions of the other edits are unchanged). It fails only if no file is found.
pub fn read_aaf<F: Read + Seek>(file: F, options: &AafOptions, media: &mut dyn MediaResolver) -> Result<Plan> {
    let mut store = Store::open(file)?;
    let root = store.object("/")?;
    let header = store.strong(&root, PID_HEADER, "Header")?;
    let content = store.strong(&header, PID_HEADER_CONTENT, "ContentStorage")?;
    let all = store.set(&content, PID_CONTENT_MOBS, "mobs")?;
    if all.len() > MAX_ITEMS {
        return Err(fail("Too many mobs"));
    }
    let mut mobs = HashMap::new();
    let mut compositions = Vec::new();
    for mob in all {
        let urn = mob_urn(&mob.bytes::<32>(PID_MOB_ID, "MobID")?);
        if mob.is(CLASS_COMPOSITION_MOB) {
            compositions.push((urn.clone(), mob.clone()));
        }
        mobs.insert(urn, mob);
    }
    let mut embedded = Vec::new();
    for e in store.set(&content, PID_CONTENT_ESSENCE, "essence data")? {
        embedded.push(mob_urn(&e.bytes::<32>(PID_ESSENCE_MOB_ID, "EssenceData MobID")?));
    }
    if let Some(id) = options.composition {
        compositions.retain(|(urn, _)| urn == id);
    }
    let [(_, comp)] = compositions.as_slice() else {
        let listed: Vec<String> = compositions.iter().map(|(u, m)| format!("({:?}, {u:?})", m.string(PID_MOB_NAME).unwrap_or_default())).collect();
        return Err(fail(format!("Choose exactly one composition by MobID: [{}]", listed.join(", "))));
    };
    let comp = comp.clone();
    let mut b = Builder {
        store,
        root,
        mobs,
        embedded,
        options,
        media,
        sources: Vec::new(),
        missing: Vec::new(),
        warnings: vec![
            "AAF subset: plugins, routing, metadata and automation other than level envelopes on edits are not transferred.".into(),
            "Fades, transitions, selectors, nested sequences and embedded media are unsupported; encountered editorial structures fail.".into(),
        ],
    };
    let mut plan_tracks = Vec::new();
    let mut frame_rate = None;
    let mut timecode_start = Rational(0, 1);
    let mut count = 0usize;
    let mut levels = Levels::default();
    let slots = b.store.vector(&comp, PID_MOB_SLOTS, "composition slots", true)?;
    for slot in slots {
        if plan_tracks.len() >= MAX_ITEMS {
            return Err(fail("Too many tracks"));
        }
        let rr = rate(&slot)?;
        let seg = b.store.strong(&slot, PID_SLOT_SEGMENT, "slot Segment")?;
        let slot_id = slot.u32(PID_SLOT_ID, "SlotID")?;
        if seg.is(CLASS_TIMECODE) {
            if frame_rate.is_some() {
                return Err(fail("Multiple timecode slots unsupported"));
            }
            let fps = u16::from_le_bytes(seg.bytes::<2>(PID_TIMECODE_FPS, "Timecode FPS")?);
            let drop = seg.bytes::<1>(PID_TIMECODE_DROP, "Timecode Drop")?[0] != 0;
            let tc_rate = if rr.round_half_even() == i128::from(fps) {
                rr
            } else if rr.d == 1 && rr.n >= SLOWEST_SAMPLE_CLOCK {
                // Logic Pro clocks the timecode slot in samples: the rate is the Timecode's own,
                // and its start, below, is still in the slot's units.
                b.warnings.push(format!(
                    "Timecode is clocked in samples: its rate is read as {fps} fps{}, so a pulled-down rate (23.976 for 24) is not told apart.",
                    if drop { " drop-frame" } else { "" }
                ));
                if drop && matches!(fps, 30 | 60) { Q::new(i128::from(fps) * 1000, 1001)? } else { Q::int(i64::from(fps)) }
            } else {
                return Err(fail("Timecode FPS disagrees with edit rate"));
            };
            frame_rate = Some(TimecodeRate { rate: tc_rate.plan()?, drop });
            timecode_start = Q::int(seg.i64(PID_TIMECODE_START, "Timecode Start")?).div(rr)?.plan()?;
            continue;
        }
        let kind = b.store.media_kind(&b.root, &seg)?;
        // "LegacySound" is the older definition of the same thing; Logic Pro writes it.
        if !matches!(kind.as_deref(), Some("Sound" | "LegacySound")) {
            b.warnings.push(format!("Skipped non-audio slot {slot_id}: {}", kind.as_deref().unwrap_or("None")));
            continue;
        }
        let physical = slot.opt_u32(PID_SLOT_PHYSICAL, "PhysicalTrackNumber")?;
        let fallback = format!("Audio {}", physical.unwrap_or(slot_id));
        let name = match slot.string(PID_SLOT_NAME) {
            Some(n) => n,
            None => {
                b.warnings.push(format!("Unnamed AAF slot {slot_id}: assigned {fallback}"));
                fallback
            }
        };
        let items =
            if seg.is(CLASS_SEQUENCE) { b.store.vector(&seg, PID_SEQUENCE_COMPONENTS, "sequence components", true)? } else { vec![seg.clone()] };
        let mut cursor = 0i64;
        let mut channels = None;
        let mut clips = Vec::new();
        for item in items {
            count += 1;
            if count > MAX_ITEMS {
                return Err(fail("Too many components"));
            }
            let len = item.length()?;
            if len < 0 {
                return Err(fail("Negative component length"));
            }
            if item.is(CLASS_FILLER) {
                cursor = cursor.checked_add(len).ok_or_else(|| fail("length overflow"))?;
                continue;
            }
            let (item, level) = b.through_gain(item, &name)?;
            if !item.is(CLASS_SOURCE_CLIP) {
                return Err(fail(format!("Unsupported component in {name}: {}", item.kind())));
            }
            let (sid, offset) = b.resolve(&item, rr, Q::int(0), &mut Vec::new())?;
            if let Some(m) = b.missing.iter_mut().find(|m| m.key == sid) {
                m.edits += 1;
                cursor = cursor.checked_add(len).ok_or_else(|| fail("length overflow"))?;
                continue;
            }
            let source = b.sources.iter().find(|s| s.key == sid).ok_or_else(|| fail("source missing"))?;
            let level = levels.line(level, cursor, rr, source.sample_rate)?;
            channels.get_or_insert(source.channels);
            let source_name = source.name.clone();
            let clip_name = item
                .bytes::<32>(PID_SOURCE_ID, "SourceID")
                .ok()
                .and_then(|id| b.mobs.get(&mob_urn(&id)))
                .and_then(|m| m.string(PID_MOB_NAME))
                .unwrap_or(source_name);
            let end = cursor.checked_add(len).ok_or_else(|| fail("length overflow"))?;
            clips.push(ImportClip {
                name: clip_name,
                source: sid,
                start: Q::int(cursor).div(rr)?.plan()?,
                end: Q::int(end).div(rr)?.plan()?,
                offset: offset.plan()?,
                level,
            });
            cursor = end;
        }
        if seg.is(CLASS_SEQUENCE) && seg.length()? != cursor {
            return Err(fail("Sequence declared length differs from components"));
        }
        let channels = match channels {
            Some(c) => c,
            None => {
                b.warnings.push(format!("Empty track {name}: mono layout assumed"));
                1
            }
        };
        plan_tracks.push(ImportTrack { name, channels, clips });
    }
    levels.notes(&mut b.warnings);
    for m in &b.missing {
        b.warnings.push(format!("Missing media: {}; locator={}; {} edit(s) skipped", m.path, m.url, m.edits));
    }
    if b.sources.is_empty() {
        return Err(no_audio_sources(b.missing.iter().map(|m| m.path.as_str())));
    }
    let sample_rate = b.sources.first().map_or(0, |s| s.sample_rate);
    if frame_rate.is_none() {
        b.warnings.push("No composition timecode: start=0, frame rate defaults to 30".into());
    }
    let mut plan = Plan {
        schema_version: 1,
        name: comp.string(PID_MOB_NAME).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| options.default_name.to_string()),
        sample_rate,
        timecode_start,
        frame_rate,
        sources: b.sources,
        tracks: plan_tracks,
        warnings: b.warnings,
    };
    plan.settle_rate(options.session_rate);
    plan.leave_out_unconverted(|wav, rate| media.converts(wav, rate));
    plan.settle_layouts()?;
    Ok(plan)
}

/// Read linked PCM and OP-Atom edits from an open AAF. Leave the file handle and
/// media access policy to the host, which can retry older WAV files via [`read_aaf`].
/// An OP-Atom recording (one mono MXF file, named by its file package) is not looked for here,
/// so its edits are kept even when no drive that holds it is connected; its WAV and AIFF sources are
/// found and checked as [`read_aaf`] does.
pub fn read_turnover_from(reader: impl Read + Seek + Send + 'static, options: &AafOptions, media: &mut dyn MediaResolver) -> Result<Plan> {
    let cut = turnover::read_from(reader, options.composition).map_err(|e| fail(e.to_string()))?;
    turnover_plan(cut, options, media)
}

/// Whether the descriptor names an MXF file. The locator can only say so for a file the descriptor
/// gives as bare PCM.
fn op_atom(src: &turnover::FileSource) -> bool {
    let named = || src.locator.as_deref().is_none_or(|url| Path::new(url).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mxf")));
    src.kind == DescriptorKind::Pcm && (src.mxf_container || named())
}

/// The channels of a linked PCM file that isn't there, as far as its own entry tells: only a mono file can carry
/// a physical track number. `Some(0)` when the entry contradicts itself.
fn missing_channels(src: &turnover::FileSource) -> Option<u32> {
    match (src.channels, src.physical_track.unwrap_or(0) > 0) {
        (None | Some(1), true) => Some(1),
        (Some(_), true) => Some(0),
        (channels, false) => channels,
    }
}

/// The channels of the file at `source`, from another file on one of its tracks: a track has one layout.
fn track_channels(tracks: &[turnover::AudioTrack], sources: &[turnover::FileSource], source: usize) -> Option<u32> {
    let on_track = tracks.iter().filter(|t| t.cuts.iter().any(|c| c.source == source));
    on_track.flat_map(|t| &t.cuts).filter_map(|c| sources.get(c.source)).find_map(missing_channels)
}

fn file_stem(path: &str) -> String {
    Path::new(path).file_stem().and_then(|v| v.to_str()).unwrap_or("Audio").to_owned()
}

/// What a file an AAF names turned out to be.
enum Found {
    /// It is there, or it is an MXF recording, which is named and not looked for here. With the path the
    /// AAF gives when the file was found elsewhere.
    Here { media: Media, relinked_from: Option<String> },
    /// A WAV that isn't there: where it was looked for, and its locator.
    Missing { path: String, url: String },
}

/// The WAV, AIFF or MXF recording that `src` names, checked against what the AAF says of it. A `wav_only` song
/// refuses a file that stands for one channel after the first, as numbers on mono recordings do elsewhere.
fn find_file(src: &turnover::FileSource, key: String, wav_only: bool, base: &Path, media: &mut dyn MediaResolver) -> Result<Found> {
    let locator = src.locator.as_deref().map(|url| locator_path(url, base));
    let named = |path: &str| if src.name.is_empty() { file_stem(path) } else { src.name.clone() };
    if op_atom(src) {
        if src.channels != Some(1) {
            return Err(fail(format!("{}: only mono MXF recordings can be imported", src.name)));
        }
        let identity = soundcraft_model::MediaIdentity::Mxf {
            file_package_umid: src.reference.file_package_umid,
            aaf_source_slot: Some(src.reference.source_slot),
            mxf_track_id: None,
            material_package_umid: None,
        };
        // A locator that can't be followed here is no loss: the file package names the recording.
        let path = locator.and_then(Result::ok).and_then(|p| p.to_str().map(str::to_owned)).unwrap_or_default();
        let (name, frames, sample_rate) = (named(&path), src.frames, src.sample_rate);
        let media = Media { file_reference: Some(identity), aiff: false, key, name, path, channels: 1, frames, sample_rate, missing: false };
        return Ok(Found::Here { media, relinked_from: None });
    }
    let locator = locator.ok_or_else(|| fail(format!("{}: no file locator", src.name)))??;
    if wav_only && src.physical_track.unwrap_or(0) > 1 {
        // Name the linked file, which an unnamed source still has, as the checks below do.
        let file = locator.display().to_string();
        let file = if src.name.is_empty() { file } else { format!("{file} ({})", src.name) };
        return Err(fail(format!("Physical channel selection / split stereo unsupported: {file}")));
    }
    let info = match media.resolve(&locator) {
        Ok(info) => info,
        Err(MediaError::Missing(path)) => return Ok(Found::Missing { path, url: src.locator.clone().unwrap_or_default() }),
        Err(MediaError::Invalid(msg)) => return Err(fail(msg)),
    };
    // Name the resolved file, so a turnover of many files says which one to fix; the
    // source's own name, when it has one, follows as context.
    let file = if src.name.is_empty() { info.path.clone() } else { format!("{} ({})", info.path, src.name) };
    if !matches!(info.channels, 1 | 2) {
        return Err(fail(format!("Only mono/stereo PCM WAV or AIFF supported: {file}")));
    }
    if info.sample_rate != src.sample_rate {
        return Err(fail(format!("Descriptor/file sample rates differ: {file}")));
    }
    if info.frames != src.frames {
        return Err(fail(format!("Descriptor/file lengths differ: {file}")));
    }
    if src.channels.is_some_and(|n| n != u32::from(info.channels)) {
        return Err(fail(format!("Descriptor/file channel counts differ: {file}")));
    }
    if src.physical_track.unwrap_or(0) > 0 && info.channels != 1 {
        return Err(fail(format!("Physical channel selection unsupported: {file}")));
    }
    let (name, frames, sample_rate) = (named(&info.path), src.frames, src.sample_rate);
    let media =
        Media { file_reference: None, aiff: info.aiff, key, name, path: info.path, channels: info.channels, frames, sample_rate, missing: false };
    Ok(Found::Here { media, relinked_from: info.relinked_from })
}

/// A PCM file that isn't there, as the AAF describes it, for its clips to be kept; `None` when they can't be.
fn missing_file(src: &turnover::FileSource, key: String, path: String, channels: u32) -> Option<Media> {
    let channels = u16::try_from(channels).ok().filter(|n| matches!(n, 1 | 2) && !path.is_empty())?;
    let name = if src.name.is_empty() { file_stem(&path) } else { src.name.clone() };
    Some(Media { file_reference: None, aiff: false, key, name, path, channels, frames: src.frames, sample_rate: src.sample_rate, missing: true })
}

fn turnover_plan(cut: turnover::Turnover, options: &AafOptions, media: &mut dyn MediaResolver) -> Result<Plan> {
    // Preserve the old WAV-only channel rules. Mixed MXF turnovers already allow
    // editorial channel numbers on independent mono recordings.
    let wav_only = !cut.sources.iter().any(op_atom);
    let mut warnings = cut.warnings;
    warnings.push("AAF imports audio edits. Plugins, routing and automation are not transferred.".into());
    let mut sources: Vec<Media> = Vec::new();
    // Each turnover file's place in `sources`; `None` for a missing PCM file that can't be kept.
    let mut placed = Vec::new();
    let mut missing = Vec::new();
    for (i, src) in cut.sources.iter().enumerate() {
        let (path, url) = match find_file(src, i.to_string(), wav_only, options.base_dir, media)? {
            Found::Here { media, relinked_from } => {
                if let Some(from) = relinked_from {
                    warnings.push(format!("Relinked {from} -> {}", media.path));
                }
                placed.push(Some(sources.len()));
                sources.push(media);
                continue;
            }
            Found::Missing { path, url } => (path, url),
        };
        missing.push((i, path.clone(), url));
        // Its clips are kept when its layout is known.
        let channels = missing_channels(src).or_else(|| track_channels(&cut.tracks, &cut.sources, i));
        let kept = channels.and_then(|channels| missing_file(src, i.to_string(), path, channels));
        placed.push(kept.is_some().then_some(sources.len()));
        sources.extend(kept);
    }
    let Some(sample_rate) = sources.iter().find(|s| !s.missing).map(|s| s.sample_rate) else {
        return Err(no_audio_sources(missing.iter().map(|(_, path, _)| path.as_str())));
    };
    let rational = |r: turnover::Ratio| Rational(r.0, r.1);
    let mut edits = vec![0usize; cut.sources.len()];
    let mut tracks = Vec::new();
    for t in cut.tracks {
        let (mut channels, mut clips) = (None, Vec::new());
        for c in t.cuts {
            if let Some(n) = edits.get_mut(c.source) {
                *n += 1;
            }
            let Some(src) = placed.get(c.source).copied().flatten().and_then(|i| sources.get(i)) else { continue };
            channels.get_or_insert(src.channels);
            let name = if c.name.is_empty() { src.name.clone() } else { c.name };
            clips.push(ImportClip {
                name,
                source: src.key.clone(),
                start: rational(c.start),
                end: rational(c.end),
                offset: rational(c.offset),
                level: Vec::new(),
            });
        }
        tracks.push(ImportTrack { name: t.name, channels: channels.unwrap_or(1), clips });
    }
    let (timecode_start, frame_rate) = match cut.timecode {
        Some((start, rate, drop)) => (rational(start), Some(TimecodeRate { rate: rational(rate), drop })),
        None => {
            warnings.push("No composition timecode: start=0, frame rate defaults to 30".into());
            (Rational(0, 1), None)
        }
    };
    let mut plan = Plan {
        schema_version: 1,
        name: cut.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| options.default_name.into()),
        sample_rate,
        timecode_start,
        frame_rate,
        sources,
        tracks,
        warnings,
    };
    plan.settle_rate(options.session_rate);
    plan.leave_out_unconverted(|wav, rate| media.converts(wav, rate));
    plan.settle_layouts()?;
    let mut kept: HashMap<String, usize> = HashMap::new();
    for c in plan.tracks.iter().flat_map(|t| &t.clips) {
        *kept.entry(c.source.clone()).or_default() += 1;
    }
    plan.sources.retain(|s| !s.missing || kept.contains_key(&s.key));
    for (i, path, url) in missing {
        let (all, n) = (edits.get(i).copied().unwrap_or(0), kept.get(&i.to_string()).copied().unwrap_or(0));
        let kept = if n > 0 { format!("{n} edit(s) kept without sound, ") } else { String::new() };
        plan.warnings.push(format!("Missing media: {path}; locator={url}; {kept}{} edit(s) skipped", all - n));
    }
    Ok(plan)
}

/// The external sound files an AAF names, for a song that has audio in the AAF too: [`read_turnover_from`] takes
/// only songs without any.
pub struct LinkedFiles {
    /// By the MobID (hexadecimal) of the media item, or the file's own, and the name its locator ends in.
    /// `None` where an item has several under one name.
    files: HashMap<(String, Option<String>), Option<turnover::FileSource>>,
}

/// The name a path ends in.
fn last_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

impl LinkedFiles {
    /// Reads what every media item in the file refers to. An item that can't be followed is left out, and its
    /// clips find no file.
    pub fn read(file: impl Read + Seek) -> Result<Self> {
        let mut store = Store::open(file)?;
        let root = store.object("/")?;
        let header = store.strong(&root, PID_HEADER, "Header")?;
        let content = store.strong(&header, PID_HEADER_CONTENT, "ContentStorage")?;
        let mut mobs = HashMap::new();
        for mob in store.set(&content, PID_CONTENT_MOBS, "mobs")? {
            mobs.insert(mob.bytes::<32>(PID_MOB_ID, "MobID")?, mob);
        }
        let mut files: HashMap<_, Option<turnover::FileSource>> = HashMap::new();
        let mut slots = HashMap::new();
        for (id, mob) in mobs.iter().filter(|(_, mob)| mob.is(CLASS_MASTER_MOB) || mob.is(CLASS_SOURCE_MOB)) {
            let item: String = id.iter().map(|b| format!("{b:02x}")).collect();
            for slot in store.vector(mob, PID_MOB_SLOTS, "mob slots", false)? {
                let Ok(Some(file)) = store.file_behind(&mobs, &mut slots, *id, slot) else { continue };
                let name = file.locator.as_deref().map(|url| last_name(&percent_decode(url)).to_owned());
                match files.entry((item.clone(), name)) {
                    Entry::Vacant(entry) => _ = entry.insert(Some(file)),
                    Entry::Occupied(mut entry) => {
                        if entry.get().as_ref().is_some_and(|known| known.reference != file.reference) {
                            entry.insert(None);
                        }
                    }
                }
            }
        }
        Ok(Self { files })
    }

    /// The file of the media item `item` whose locator ends in the name of `path`.
    fn named(&self, item: &str, path: Option<&str>) -> Result<&turnover::FileSource> {
        let by = |path: Option<&str>| self.files.get(&(item.to_owned(), path.map(|p| last_name(p).to_owned())));
        // The document gives a relative locator as it is written, and any other decoded.
        match by(path).or_else(|| by(Some(&percent_decode(path?)))) {
            Some(Some(file)) => Ok(file),
            Some(None) => Err(fail("which channel or file of its recording it means can't be told")),
            None => Err(fail("its file is not a WAV, AIFF or MXF recording that can be imported")),
        }
    }

    /// Finds the file of the media item `item` that the AAF names `path`, as an import without audio in the
    /// AAF does. A missing PCM file is described with `channels` when the AAF doesn't say how many it has.
    pub fn find(
        &self,
        item: &str,
        path: Option<&str>,
        channels: Option<u32>,
        base: &Path,
        media: &mut dyn MediaResolver,
    ) -> Result<(Media, Option<String>)> {
        let src = self.named(item, path)?;
        match find_file(src, String::new(), false, base, media)? {
            Found::Here { media, relinked_from } => Ok((media, relinked_from)),
            Found::Missing { path, .. } => {
                let channels = missing_channels(src).or(channels).ok_or_else(|| fail(format!("{path}: file not found")))?;
                let media = missing_file(src, String::new(), path.clone(), channels);
                media.map(|m| (m, None)).ok_or_else(|| fail(format!("{path}: file not found")))
            }
        }
    }
}

/// A MobID in the byte order of an MXF file package's UMID (SMPTE ST 330). An AAF stores its material number
/// as an AUID, and may have the two halves of one that is an SMPTE label swapped.
fn package_umid(mut id: [u8; 32]) -> [u8; 32] {
    let label = id[11] == 0 && id[24..30] == [0x06, 0x0e, 0x2b, 0x34, 0x7f, 0x7f];
    for field in [16..20, 20..22, 22..24] {
        id[field].reverse();
    }
    if label {
        id[16..].rotate_left(8);
    }
    id
}

impl<F: Read + Seek> Store<F> {
    /// The file that a media item's slot leads to, or `None` when it leads to none that is a WAV or PCM file.
    /// `slots` keeps the slots of each mob met by their number: many can lead to one with many.
    fn file_behind(
        &mut self,
        mobs: &HashMap<[u8; 32], Obj>,
        slots: &mut HashMap<[u8; 32], HashMap<u32, Obj>>,
        id: [u8; 32],
        slot: Obj,
    ) -> Result<Option<turnover::FileSource>> {
        let (mut id, mut slot) = (id, slot);
        for _ in 0..MAX_SOURCE_DEPTH {
            let Some(mob) = mobs.get(&id) else { return Ok(None) };
            if mob.is(CLASS_SOURCE_MOB) {
                return self.described(id, mob, &slot);
            }
            if !mob.is(CLASS_MASTER_MOB) {
                return Ok(None);
            }
            let mut clip = self.strong(&slot, PID_SLOT_SEGMENT, "slot Segment")?;
            if clip.is(CLASS_SEQUENCE) {
                let parts = self.vector(&clip, PID_SEQUENCE_COMPONENTS, "sequence components", true)?;
                let Some(first) = parts.into_iter().find(|c| c.is(CLASS_SOURCE_CLIP)) else { return Ok(None) };
                clip = first;
            }
            if !clip.is(CLASS_SOURCE_CLIP) {
                return Ok(None);
            }
            let slot_id = clip.u32(PID_SOURCE_SLOT_ID, "SourceMobSlotID")?;
            id = clip.bytes::<32>(PID_SOURCE_ID, "SourceID")?;
            let Some(next) = mobs.get(&id) else { return Ok(None) };
            let numbered = match slots.entry(id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let mut numbered = HashMap::new();
                    for slot in self.vector(next, PID_MOB_SLOTS, "mob slots", true)? {
                        if let Ok(n) = slot.u32(PID_SLOT_ID, "SlotID") {
                            numbered.entry(n).or_insert(slot);
                        }
                    }
                    entry.insert(numbered)
                }
            };
            let Some(found) = numbered.get(&slot_id) else { return Ok(None) };
            slot = found.clone();
        }
        Ok(None)
    }

    /// The definition that a weak reference names.
    fn reference_key(object: &Obj, pid: u16) -> Option<&[u8]> {
        let (_, d) = object.props.get(&pid).filter(|(form, _)| *form == SF_WEAK_REF)?;
        d.get(5..5 + usize::from(*d.get(4)?))
    }

    fn described(&mut self, id: [u8; 32], mob: &Obj, slot: &Obj) -> Result<Option<turnover::FileSource>> {
        let Some(desc) = self.opt_strong(mob, PID_SOURCE_MOB_DESCRIPTOR, "EssenceDescription")? else { return Ok(None) };
        let (Some(kind), Some(fields)) = (DescriptorKind::from_auid_le(desc.auid), desc.audio_descriptor()) else { return Ok(None) };
        let (num, den) = fields.sample_rate().map_err(|e| descriptor_error("SampleRate", e))?;
        // A length counts in this rate, which is the audio's own unless the descriptor gives that too.
        let counted = Q::new(i128::from(num), i128::from(den))?;
        let audio = if desc.has(PID_AUDIO_SAMPLING_RATE) { desc.rational(PID_AUDIO_SAMPLING_RATE, "AudioSamplingRate")? } else { counted };
        let rate = u32::try_from(audio.n).ok().filter(|n| audio.d == 1 && *n > 0).ok_or_else(|| fail("Invalid audio sample rate"))?;
        let length = Q::int(fields.length().map_err(|e| descriptor_error("Length", e))?).div(counted)?;
        let frames = Q::new(length.n.checked_mul(i128::from(rate)).ok_or_else(|| fail("length overflow"))?, length.d)?;
        let frames = u64::try_from(frames.n).ok().filter(|n| frames.d == 1 && *n > 0).ok_or_else(|| fail("Invalid file sample length"))?;
        let locators = self.vector(&desc, PID_DESCRIPTOR_LOCATORS, "locators", false)?;
        let locator = match locators.as_slice() {
            [] => None,
            [one] => one.string(PID_URL_STRING),
            _ => return Ok(None),
        };
        Ok(Some(turnover::FileSource {
            reference: craft_aaf::aaf::FileReference { file_package_umid: package_umid(id), source_slot: slot.u32(PID_SLOT_ID, "SlotID")? },
            name: mob.string(PID_MOB_NAME).unwrap_or_default(),
            locator,
            kind,
            mxf_container: Self::reference_key(&desc, PID_CONTAINER_FORMAT) == Some(&CONTAINER_MXF),
            channels: desc.opt_u32(PID_CHANNELS, "Channels")?,
            physical_track: slot.opt_u32(PID_SLOT_PHYSICAL, "PhysicalTrackNumber")?,
            frames,
            sample_rate: rate,
        }))
    }
}

/// PCM WAV header properties. Reads chunk headers only; sample data is not loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub frames: u64,
    /// The length of the samples in bytes, as the header gives it: a file cut short has fewer.
    pub bytes: u64,
}

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [3, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];

/// Integer and floating-point PCM WAVE only (formats 1 and 3, or WAVE_FORMAT_EXTENSIBLE with either
/// subtype). A file over 4 GiB is an RF64 (or BW64) one: its `ds64` chunk holds the length of the
/// samples, which doesn't fit in the `data` chunk's own 32 bits (EBU Tech 3306).
pub fn wav_info<R: Read + Seek>(mut r: R) -> std::result::Result<WavInfo, String> {
    let mut head = [0u8; 12];
    r.read_exact(&mut head).map_err(|_| "not a RIFF/WAVE file".to_string())?;
    let long = matches!(&head[..4], b"RF64" | b"BW64");
    if !(long || &head[..4] == b"RIFF") || &head[8..] != b"WAVE" {
        return Err("Only mono/stereo PCM WAV supported (not RIFF/WAVE)".into());
    }
    let mut long_data: Option<u64> = None;
    let mut fmt: Option<(u32, u16, u16)> = None;
    for _ in 0..4096 {
        let mut ch = [0u8; 8];
        if r.read_exact(&mut ch).is_err() {
            break;
        }
        let size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        let padded = u64::from(size) + u64::from(size & 1);
        match &ch[..4] {
            b"fmt " => {
                let mut f = vec![0u8; usize::try_from(size.min(64)).unwrap_or(64)];
                r.read_exact(&mut f).map_err(|_| "truncated WAV fmt chunk".to_string())?;
                let u16_at = |i: usize| f.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
                let tag = u16_at(0).ok_or("truncated WAV fmt chunk")?;
                let channels = u16_at(2).ok_or("truncated WAV fmt chunk")?;
                let rate = f.get(4..8).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or("truncated WAV fmt chunk")?;
                let bits = u16_at(14).ok_or("truncated WAV fmt chunk")?;
                let is = |format: u16, subtype: &[u8; 16]| tag == format || (tag == 0xfffe && f.get(24..40) == Some(&subtype[..]));
                let float = is(3, &KSDATAFORMAT_SUBTYPE_IEEE_FLOAT) && matches!(bits, 32 | 64);
                if !float && !is(1, &KSDATAFORMAT_SUBTYPE_PCM) {
                    return Err("Only mono/stereo PCM WAV supported".into());
                }
                fmt = Some((rate, channels, bits));
                r.seek(SeekFrom::Current(i64::try_from(padded).unwrap_or(i64::MAX) - f.len() as i64)).map_err(|e| e.to_string())?;
            }
            b"ds64" if long && size >= 16 => {
                // The size of the whole file, then that of the samples.
                let mut sizes = [0u8; 16];
                r.read_exact(&mut sizes).map_err(|_| "truncated WAV ds64 chunk".to_string())?;
                let [_, _, _, _, _, _, _, _, data @ ..] = sizes;
                long_data = Some(u64::from_le_bytes(data));
                r.seek(SeekFrom::Current(i64::try_from(padded - 16).map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
            }
            b"data" => {
                let size = if long && size == u32::MAX { long_data.ok_or("WAV data size missing (no ds64 chunk)")? } else { u64::from(size) };
                let (sample_rate, channels, bits) = fmt.ok_or("WAV data before fmt chunk")?;
                let frame = u64::from(channels) * u64::from(bits.div_ceil(8));
                if frame == 0 || sample_rate == 0 {
                    return Err("invalid WAV format".into());
                }
                return Ok(WavInfo { channels, sample_rate, frames: size / frame, bytes: size });
            }
            _ => {
                r.seek(SeekFrom::Current(i64::try_from(padded).map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
            }
        }
    }
    Err("WAV data chunk not found".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rationals_reduce_and_round_like_python() {
        let r = Q::new(24000, 1001).unwrap();
        assert_eq!(r.round_half_even(), 24);
        assert_eq!(Q::new(5, 2).unwrap().round_half_even(), 2);
        assert_eq!(Q::new(7, 2).unwrap().round_half_even(), 4);
        assert_eq!(Q::int(48).div(Q::int(96)).unwrap(), Q { n: 1, d: 2 });
        assert!(Q::new(1, 0).is_err());
    }

    #[test]
    fn aggregate_property_budget_is_checked_before_allocation() {
        assert_eq!(property_total(0, MAX_PROPERTY_BYTES).unwrap(), MAX_PROPERTY_BYTES);
        assert!(property_total(0, MAX_PROPERTY_BYTES + 1).is_err());
        assert!(property_total(MAX_PROPERTY_BYTES, 1).is_err());
        assert!(property_total(usize::MAX, 1).is_err());
    }

    #[test]
    fn locators_accept_only_local_files() {
        let base = Path::new("/base");
        assert_eq!(locator_path("file:///Macintosh%20HD/a%23b.wav", base).unwrap(), PathBuf::from("/Macintosh HD/a#b.wav"));
        assert_eq!(locator_path("file://localhost/x.wav", base).unwrap(), PathBuf::from("/x.wav"));
        assert_eq!(locator_path("rel%C3%A1.wav", base).unwrap(), PathBuf::from("/base/relá.wav"));
        assert!(locator_path("http://host/x.wav", base).is_err());
        assert!(locator_path("//server/x.wav", base).is_err());
        assert!(locator_path("file:///x.wav?y", base).is_err());
        assert!(locator_path("file:///x.wav#y", base).is_err());
    }

    #[test]
    fn a_locator_on_a_server_keeps_only_its_path() {
        let base = Path::new("/base");
        assert_eq!(locator_path("file://server/Session%20Files/a.wav", base).unwrap(), PathBuf::from("/Session Files/a.wav"));
    }

    #[test]
    fn a_rooted_locator_from_another_machine_keeps_its_path() {
        // Exporters write the path on their own machine: a Mac volume, or a Windows drive after the
        // `file:///` root. On Windows neither has a drive prefix of the local kind, yet both name a file
        // by its full path, so they are taken as given and never joined to the AAF folder.
        let base = Path::new("/base");
        assert_eq!(locator_path("file:///Users/me/a.wav", base).unwrap(), PathBuf::from("/Users/me/a.wav"));
        assert_eq!(locator_path("file:///C:/Users/me/a.wav", base).unwrap(), PathBuf::from("/C:/Users/me/a.wav"));
        assert_eq!(locator_path("/Volumes/Media/a.wav", base).unwrap(), PathBuf::from("/Volumes/Media/a.wav"));
    }

    #[test]
    fn locators_never_walk_out_of_the_aaf_folder() {
        let base = Path::new("/base");
        assert_eq!(locator_path("Audio%20Files/a.wav", base).unwrap(), PathBuf::from("/base/Audio Files/a.wav"));
        assert_eq!(locator_path("./a.wav", base).unwrap(), PathBuf::from("/base/a.wav"));
        for url in [
            "../a.wav",
            "Audio Files/../../a.wav",
            "%2E%2E/a.wav",
            "%2e%2e%2Fsecret.wav",
            "file:///base/../etc/a.wav",
            "file:///base/Audio%20Files/%2E%2E/%2E%2E/a.wav",
            "a.wav%00.txt",
            "file:///base/folder/",
            "",
            "smb://server/share/a.wav",
            "javascript:alert(1)",
        ] {
            assert!(locator_path(url, base).is_err(), "{url}");
        }
    }

    #[test]
    fn mob_ids_print_as_smpte_urns() {
        let mut b = [0u8; 32];
        b[..12].copy_from_slice(&[0x06, 0x0a, 0x2b, 0x34, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x0f, 0x00]);
        b[12] = 0x13;
        b[16..20].copy_from_slice(&0x4fa5c20fu32.to_le_bytes());
        b[20..22].copy_from_slice(&0x4e30u16.to_le_bytes());
        b[22..24].copy_from_slice(&0x1e50u16.to_le_bytes());
        b[24..32].copy_from_slice(&[0x06, 0x0e, 0x2b, 0x34, 0x7f, 0x7f, 0x2a, 0x80]);
        assert_eq!(mob_urn(&b), "urn:smpte:umid:060a2b34.01010101.01010f00.13000000.060e2b34.7f7f2a80.4fa5c20f.4e301e50");
        let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
        assert_eq!(mob_urn_from_hex(&hex), Some(mob_urn(&b)));
        assert_eq!(mob_urn_from_hex(&hex[1..]), None);
        assert_eq!(mob_urn_from_hex(&format!("{}zz", &hex[2..])), None);
        // a sign is not a hex digit, though `from_str_radix` would take one
        assert_eq!(mob_urn_from_hex(&format!("+{}", &hex[1..])), None);
    }

    fn wav(tag: u16, channels: u16, bits: u16, data: u32, junk: u32) -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WAVE".to_vec();
        v.extend(b"JUNK");
        v.extend(junk.to_le_bytes());
        v.extend(vec![0; (junk + (junk & 1)) as usize]);
        v.extend(b"fmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(tag.to_le_bytes());
        v.extend(channels.to_le_bytes());
        v.extend(48000u32.to_le_bytes());
        v.extend((48000 * u32::from(channels) * u32::from(bits / 8)).to_le_bytes());
        v.extend((channels * bits / 8).to_le_bytes());
        v.extend(bits.to_le_bytes());
        v.extend(b"data");
        v.extend(data.to_le_bytes());
        v
    }

    #[test]
    fn wav_headers_are_read_without_sample_data() {
        let info = wav_info(std::io::Cursor::new(wav(1, 2, 24, 6 * 1000, 3))).unwrap();
        assert_eq!(info, WavInfo { channels: 2, sample_rate: 48000, frames: 1000, bytes: 6000 });
        let info = wav_info(std::io::Cursor::new(wav(3, 1, 32, 400, 0))).unwrap();
        assert_eq!(info, WavInfo { channels: 1, sample_rate: 48000, frames: 100, bytes: 400 });
        assert_eq!(wav_info(std::io::Cursor::new(wav(3, 1, 64, 800, 0))).unwrap().frames, 100);
        assert!(wav_info(std::io::Cursor::new(wav(3, 1, 16, 400, 0))).is_err(), "there is no 16-bit float");
        assert!(wav_info(std::io::Cursor::new(wav(17, 1, 4, 400, 0))).is_err(), "ADPCM");
        assert!(wav_info(std::io::Cursor::new(b"RIFX\0\0\0\0WAVE".to_vec())).is_err());
    }

    /// [`wav`] as an RF64 or BW64 file (`form`) whose `ds64` chunk, when there is one, gives the length of the samples.
    fn long_wav(form: &[u8; 4], ds64: Option<u64>, data: u32) -> Vec<u8> {
        let mut v = [&form[..], &[0xff; 4], b"WAVE"].concat();
        if let Some(samples) = ds64 {
            v.extend(b"ds64");
            v.extend(28u32.to_le_bytes());
            v.extend((samples + 100).to_le_bytes());
            v.extend(samples.to_le_bytes());
            v.extend([0; 12]);
        }
        v.extend(&wav(1, 2, 24, data, 3)[12..]);
        v
    }

    #[test]
    fn a_wav_over_4_gib_gives_its_length_in_a_chunk_of_its_own() {
        let info = |wav: Vec<u8>| wav_info(std::io::Cursor::new(wav));
        for form in [b"RF64", b"BW64"] {
            let found = info(long_wav(form, Some(6 * 1_000_000_000), u32::MAX)).unwrap();
            assert_eq!(found, WavInfo { channels: 2, sample_rate: 48000, frames: 1_000_000_000, bytes: 6_000_000_000 });
            // A writer that ends up below 4 GiB may keep the length where a RIFF file has it.
            assert_eq!(info(long_wav(form, Some(0), 6 * 1000)).unwrap().frames, 1000);
            assert!(info(long_wav(form, None, u32::MAX)).is_err(), "nothing says how long it is");
            let cut_off = long_wav(form, Some(6 * 1000), u32::MAX);
            assert!(info(cut_off[..30].to_vec()).is_err());
        }
        // In a RIFF file such a chunk has no meaning.
        assert_eq!(info(long_wav(b"RIFF", Some(6 * 1_000_000_000), 6 * 1000)).unwrap().frames, 1000);
    }

    /// The line of an edit that begins at `start` and has these points (position in it, gain): samples and decibels.
    fn line(start: i64, rate: i64, hz: u32, points: &[((i128, i128), f64)]) -> Vec<(i64, f32)> {
        let points = points.iter().map(|&((n, d), gain)| (Q::new(n, d).unwrap(), gain)).collect();
        let line = Levels::default().line(EditLevel::Envelope(points), start, Q::int(rate), hz).unwrap();
        line.iter().map(|p| (p.at.samples(hz).unwrap(), p.db)).collect()
    }

    #[test]
    fn a_level_lands_on_the_samples_of_its_clip() {
        // A clip from frame 1 to frame 2 is a sample shorter at this rate than one from frame 0: 1838 to 3675.
        assert_eq!(line(1, 24, 44_100, &[((0, 1), 1.0), ((1, 1), 0.5)]).last().unwrap().0, 1837);
        // Half a frame into the edit is where it says, not at a frame.
        let step = line(0, 24, 48_000, &[((0, 1), 1.0), ((1, 2), 1.0), ((1, 2), 0.5), ((24, 1), 0.5)]);
        assert!(step.iter().any(|p| p.0 == 1000 && p.1 < -6.0) && step.iter().any(|p| p.0 == 999 && p.1 == 0.0), "{step:?}");
        // A step at the first point keeps the level before it: an edit of 1000 samples, -6 dB until sample 250, then 0 dB.
        let first = line(0, 1000, 1000, &[((250, 1), 0.5), ((250, 1), 1.0), ((1000, 1), 1.0)]);
        assert_eq!(first.len(), 3, "{first:?}");
        assert!(first[0].0 == 249 && (first[0].1 + 6.0206).abs() < 1e-3, "{first:?}");
        assert!(first[1] == (250, 0.0) && first[2] == (1000, 0.0), "{first:?}");
        // At the first sample there is nothing before the step.
        assert_eq!(line(0, 1000, 1000, &[((0, 1), 0.5), ((0, 1), 1.0), ((1000, 1), 1.0)]), [(0, 0.0), (1000, 0.0)]);
        // Points closer together than the recording's samples.
        let dense = line(0, 96_000, 48_000, &[((0, 1), 0.5), ((1, 1), 1.0), ((2, 1), 0.5), ((96, 1), 0.5)]);
        assert!(dense.is_sorted_by(|a, b| a.0 < b.0) && dense.last().unwrap().0 == 48, "{dense:?}");
    }

    /// A point at each sample from 0 that jumps by 20 dB: none can be left out.
    fn jumps(count: i64) -> impl Iterator<Item = (i64, f64)> + Clone {
        (0..count).map(|i| (i, if i % 2 == 0 { 1.0 } else { 0.1 }))
    }

    #[test]
    fn a_line_of_exactly_the_most_points_is_drawn_whole() {
        let most = level::MAX_POINTS;
        let exact = level::draw(jumps(most as i64), true, &mut 0);
        assert!(exact.is_some_and(|d| !d.coarse && d.line.len() == most));
        assert!(level::draw(jumps(most as i64 + 1), true, &mut 0).is_none());
    }

    #[test]
    fn a_point_at_the_last_sample_takes_its_place_before_the_count() {
        // 2,000 samples, and a second level at the last: the line has 2,000 points, not 2,001.
        let most = level::MAX_POINTS as i64;
        let drawn = level::draw(jumps(most).chain([(most - 1, 0.5)]), true, &mut 0);
        assert!(drawn.is_some_and(|d| !d.coarse && d.line.len() as i64 == most && d.line.last().is_some_and(|p| p.0 == most - 1)));
    }

    #[test]
    fn a_step_at_the_first_point_keeps_the_level_before_it() {
        let drawn = level::draw([(250, 0.5), (250, 1.0), (1_000, 1.0)].into_iter(), true, &mut 0);
        assert_eq!(drawn.map(|d| d.line.into_iter().map(|p| p.0).collect::<Vec<_>>()), Some(vec![249, 250, 1_000]));
    }

    #[test]
    fn points_out_of_order_are_left_out_even_when_they_round_to_one_sample() {
        // Both are sample 0 of a clip at 48 kHz, but the second is before the first.
        let points = vec![(Q::new(1, 100_000).unwrap(), 0.5), (Q::int(0), 0.25)];
        let (mut levels, mut notes) = (Levels::default(), Vec::new());
        assert!(levels.line(EditLevel::Envelope(points), 0, Q::int(48_000), 48_000).unwrap().is_empty());
        levels.notes(&mut notes);
        assert!(matches!(notes.as_slice(), [n] if n.starts_with("Clip levels are not transferred: 1 edit(s)")), "{notes:?}");
    }

    #[test]
    fn a_level_that_moves_too_much_for_a_gain_line_is_left_out_and_said() {
        let points = (0..10_000).map(|i| (Q::int(i * 48), if i % 2 == 0 { 0.25 } else { 4.0 })).collect();
        let (mut levels, mut notes) = (Levels::default(), Vec::new());
        assert!(levels.line(EditLevel::Envelope(points), 0, Q::int(48_000), 48_000).unwrap().is_empty());
        levels.notes(&mut notes);
        assert!(matches!(notes.as_slice(), [n] if n.contains("not transferred: 1 edit(s)")), "{notes:?}");
    }

    #[test]
    fn a_level_above_the_range_is_said_and_logic_pros_silence_is_not() {
        let note = |gain: f64| {
            let (mut levels, mut notes) = (Levels::default(), Vec::new());
            let points = vec![(Q::int(0), 1.0), (Q::int(48_000), gain)];
            levels.line(EditLevel::Envelope(points), 0, Q::int(48_000), 48_000).unwrap();
            levels.notes(&mut notes);
            notes.iter().any(|n| n.contains("were limited to it on 1 edit(s)"))
        };
        assert_eq!([1e3, 6.146_7e-8, 0.0].map(note), [true, false, false]);
    }
}
