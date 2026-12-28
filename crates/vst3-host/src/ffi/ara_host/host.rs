//! The factory, and what the plugin calls: samples, archives, tempo and meters, notifications, transport requests.

use super::api;
use super::api::{Bool, FALSE, Ref, Str, TRUE};
use super::read_string;
use soundcraft_dsp::ara::{AraAudio, AraMeter, AraRequest, AraTempo};
use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Most samples per channel handed over in one inner step, so a plugin that asks for a whole recording at once doesn't
/// make us hold two more copies of it.
const READ_CHUNK: usize = 1 << 16;
/// Transport requests kept until the UI asks for them.
const MAX_REQUESTS: usize = 64;
/// The largest archive a plugin may write (a session stores states of up to 64 MiB).
const MAX_ARCHIVE: usize = 48 << 20;

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A plugin's ARA factory: the static description a plugin that speaks ARA gives of itself.
#[derive(Clone, Copy)]
pub struct Factory {
    ptr: *const api::Factory,
}

// SAFETY: a factory is constant data of a module that stays mapped for the life of the process.
unsafe impl Send for Factory {}

/// The factories told which generation we speak, and how many of our documents each has.
static INITIALIZED: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

unsafe extern "C" fn on_assert(category: i32, _problem: *const c_void, diagnosis: Str) {
    // SAFETY: the plugin passes a NUL-terminated message or null.
    log::warn!("ARA plugin: failed assertion ({category}): {}", unsafe { read_string(diagnosis) });
}

/// Where the function a failed assertion calls is kept: the plugin reads it from here for as long as it is loaded, and a
/// debug build may put its own in its place, so it is writable.
static ASSERT: AtomicPtr<c_void> = AtomicPtr::new(on_assert as *mut c_void);

impl Factory {
    /// Takes the factory a plugin's entry point returned. `None` when it is null, incomplete, or speaks no generation
    /// this host does (2.0 or 2.3).
    ///
    /// # Safety
    /// `ptr` is null or an `ARAFactory` that stays valid for the life of the process (its module is never unloaded).
    pub unsafe fn from_raw(ptr: *const c_void) -> Option<Factory> {
        let ptr = ptr.cast::<api::Factory>();
        if ptr.is_null() {
            return None;
        }
        // SAFETY: the first member of every generation's factory.
        let size = unsafe { (&raw const (*ptr).structSize).read_unaligned() };
        // SAFETY: only computes the member's address.
        if !api::has_field::<api::Factory, _>(size, |f| unsafe { &raw const (*f).supportedPlaybackTransformationFlags }) {
            return None;
        }
        let f = Factory { ptr };
        f.generation()?;
        (f.read(|p| p.createDocumentControllerWithDocument.is_some()) && f.read(|p| !p.documentArchiveID.is_null())).then_some(f)
    }

    /// Reads members up to `supportedPlaybackTransformationFlags`, which `from_raw` checked for.
    pub(super) fn read<T>(&self, get: impl Fn(&Members) -> T) -> T {
        // SAFETY: `from_raw` checked that the struct reaches this far; unaligned because ARA packs its structs.
        let m = unsafe {
            Members {
                lowest: (&raw const (*self.ptr).lowestSupportedApiGeneration).read_unaligned(),
                highest: (&raw const (*self.ptr).highestSupportedApiGeneration).read_unaligned(),
                plugInName: (&raw const (*self.ptr).plugInName).read_unaligned(),
                initializeARAWithConfiguration: (&raw const (*self.ptr).initializeARAWithConfiguration).read_unaligned(),
                uninitializeARA: (&raw const (*self.ptr).uninitializeARA).read_unaligned(),
                createDocumentControllerWithDocument: (&raw const (*self.ptr).createDocumentControllerWithDocument).read_unaligned(),
                documentArchiveID: (&raw const (*self.ptr).documentArchiveID).read_unaligned(),
                compatible: (
                    (&raw const (*self.ptr).compatibleDocumentArchiveIDsCount).read_unaligned(),
                    (&raw const (*self.ptr).compatibleDocumentArchiveIDs).read_unaligned(),
                ),
                analyzeable: (
                    (&raw const (*self.ptr).analyzeableContentTypesCount).read_unaligned(),
                    (&raw const (*self.ptr).analyzeableContentTypes).read_unaligned(),
                ),
                transformations: (&raw const (*self.ptr).supportedPlaybackTransformationFlags).read_unaligned(),
            }
        };
        get(&m)
    }

    /// The generation to speak with it: 2.3 when it can, else 2.0.
    fn generation(&self) -> Option<i32> {
        let (lowest, highest) = self.read(|f| (f.lowest, f.highest));
        [api::API_2_3_FINAL, api::API_2_0_FINAL].into_iter().find(|g| (lowest..=highest).contains(g))
    }

    pub(super) fn same(&self, other: &Factory) -> bool {
        std::ptr::eq(self.ptr, other.ptr)
    }

    pub fn name(&self) -> String {
        // SAFETY: a string of the plugin's constant data.
        self.read(|f| unsafe { read_string(f.plugInName) })
    }

    pub(super) fn archive_id(&self) -> String {
        // SAFETY: as above.
        self.read(|f| unsafe { read_string(f.documentArchiveID) })
    }

    /// Whether the plugin can read an archive of kind `id`.
    pub(super) fn reads_archive(&self, id: &str) -> bool {
        if id == self.archive_id() {
            return true;
        }
        let (n, ids) = self.read(|f| f.compatible);
        // SAFETY: the plugin's own array of `n` strings.
        !ids.is_null() && (0..n.min(256)).any(|i| unsafe { read_string(ids.add(i).read_unaligned()) } == id)
    }

    /// Whether it can play a region faster or slower than it was recorded.
    pub fn stretches(&self) -> bool {
        self.read(|f| f.transformations) & api::TRANSFORM_TIMESTRETCH != 0
    }

    /// What it can find out about a recording by analysis.
    pub(super) fn analyses(&self) -> Vec<i32> {
        let (n, types) = self.read(|f| f.analyzeable);
        if types.is_null() {
            return Vec::new();
        }
        // SAFETY: the plugin's own array of `n` numbers.
        (0..n.min(64)).map(|i| unsafe { types.add(i).read_unaligned() }).collect()
    }

    /// Tells the plugin which generation we speak, once, and counts one more document.
    pub(super) fn open(&self) {
        let mut all = lock(&INITIALIZED);
        let at = self.ptr as usize;
        if let Some((_, docs)) = all.iter_mut().find(|(p, _)| *p == at) {
            *docs += 1;
            return;
        }
        let config = api::InterfaceConfiguration {
            structSize: size_of::<api::InterfaceConfiguration>(),
            desiredApiGeneration: self.generation().unwrap_or(api::API_2_0_FINAL),
            assertFunctionAddress: ASSERT.as_ptr().cast::<api::AssertFunction>(),
        };
        if let Some(init) = self.read(|f| f.initializeARAWithConfiguration) {
            // SAFETY: called once before anything else of the factory; `config` lives for the call.
            unsafe { init(&raw const config) };
        }
        all.push((at, 1));
    }

    pub(super) fn close(&self) {
        let at = self.ptr as usize;
        if let Some((_, docs)) = lock(&INITIALIZED).iter_mut().find(|(p, _)| *p == at) {
            *docs = docs.saturating_sub(1);
        }
    }
}

/// The factory's members, copied out of the packed struct.
#[allow(non_snake_case)]
pub(super) struct Members {
    lowest: i32,
    highest: i32,
    plugInName: Str,
    initializeARAWithConfiguration: Option<unsafe extern "C" fn(*const api::InterfaceConfiguration)>,
    uninitializeARA: Option<unsafe extern "C" fn()>,
    pub createDocumentControllerWithDocument: Option<
        unsafe extern "C" fn(*const api::DocumentControllerHostInstance, *const api::DocumentProperties) -> *const api::DocumentControllerInstance,
    >,
    documentArchiveID: Str,
    compatible: (usize, *const Str),
    analyzeable: (usize, *const i32),
    transformations: i32,
}

/// Ends ARA for every plugin none of our documents is left of. Call before the plugins' modules exit.
pub fn uninitialize_unused() {
    lock(&INITIALIZED).retain(|&(at, docs)| {
        if docs > 0 {
            return true;
        }
        let f = Factory { ptr: at as *const api::Factory };
        if let Some(end) = f.read(|f| f.uninitializeARA) {
            // SAFETY: balanced with `open`'s initialization; no document of it exists.
            unsafe { end() };
        }
        false
    });
}

/// A recording as the plugin sees it: its host reference points here.
pub(super) struct HostSource {
    pub audio: Mutex<Arc<dyn AraAudio>>,
    /// The last analysis progress it reported; `None` when it isn't analysing.
    pub analysis: Mutex<Option<f32>>,
}

/// One reader of a recording. The plugin uses each from one thread at a time.
struct Reader {
    audio: Arc<dyn AraAudio>,
    doubles: bool,
}

/// An archive being read or written: the host reference of `store` and `restore`.
pub(super) struct Archive {
    pub data: Mutex<Vec<u8>>,
    pub id: CString,
}

enum Events {
    Tempo(Vec<api::ContentTempoEntry>),
    Meters(Vec<api::ContentBarSignature>),
}

/// What the plugin's callbacks reach, from any of its threads.
pub(super) struct HostSide {
    pub tempo: Mutex<(Vec<AraTempo>, Vec<AraMeter>)>,
    pub sources: Mutex<HashMap<u64, Arc<HostSource>>>,
    pub requests: Mutex<Vec<AraRequest>>,
    /// The plugin's edits changed since the state was last stored.
    pub changed: AtomicBool,
    /// Goes up when what a clip holds may have changed.
    pub content: AtomicU64,
}

impl HostSide {
    pub fn new() -> Arc<HostSide> {
        Arc::new(HostSide {
            tempo: Mutex::default(),
            sources: Mutex::default(),
            requests: Mutex::default(),
            changed: AtomicBool::new(false),
            content: AtomicU64::new(0),
        })
    }

    /// The callbacks' tables, with this as every controller's host reference.
    pub fn instance(self: &Arc<Self>) -> api::DocumentControllerHostInstance {
        let me = Arc::as_ptr(self).cast_mut().cast::<c_void>();
        api::DocumentControllerHostInstance {
            structSize: size_of::<api::DocumentControllerHostInstance>(),
            audioAccessControllerHostRef: me,
            audioAccessControllerInterface: &raw const AUDIO,
            archivingControllerHostRef: me,
            archivingControllerInterface: &raw const ARCHIVING,
            contentAccessControllerHostRef: me,
            contentAccessControllerInterface: &raw const CONTENT,
            modelUpdateControllerHostRef: me,
            modelUpdateControllerInterface: &raw const UPDATES,
            playbackControllerHostRef: me,
            playbackControllerInterface: &raw const PLAYBACK,
        }
    }

    fn request(&self, r: AraRequest) {
        let mut all = lock(&self.requests);
        if all.len() < MAX_REQUESTS {
            all.push(r);
        }
    }
}

/// # Safety
/// `r` is the host reference given with [`HostSide::instance`]; the document keeps it alive.
unsafe fn side<'a>(r: Ref) -> Option<&'a HostSide> {
    // SAFETY: the caller's promise.
    unsafe { r.cast::<HostSide>().as_ref() }
}

static AUDIO: api::AudioAccessControllerInterface = api::AudioAccessControllerInterface {
    structSize: size_of::<api::AudioAccessControllerInterface>(),
    createAudioReaderForSource: Some(create_reader),
    readAudioSamples: Some(read_samples),
    destroyAudioReader: Some(destroy_reader),
};

unsafe extern "C" fn create_reader(_: Ref, source: Ref, doubles: Bool) -> Ref {
    // SAFETY: the host reference of a source we made, which lives as long as the document.
    let Some(source) = (unsafe { source.cast::<HostSource>().as_ref() }) else { return std::ptr::null_mut() };
    let audio = Arc::clone(&lock(&source.audio));
    Box::into_raw(Box::new(Reader { audio, doubles: doubles != FALSE })).cast()
}

unsafe extern "C" fn destroy_reader(_: Ref, reader: Ref) {
    if !reader.is_null() {
        // SAFETY: made by `create_reader`, destroyed once.
        drop(unsafe { Box::from_raw(reader.cast::<Reader>()) });
    }
}

unsafe extern "C" fn read_samples(_: Ref, reader: Ref, position: i64, count: i64, buffers: *const *mut c_void) -> Bool {
    // SAFETY: a live reader of `create_reader`.
    let Some(reader) = (unsafe { reader.cast::<Reader>().as_ref() }) else { return FALSE };
    let Ok(count) = usize::try_from(count) else { return FALSE };
    if buffers.is_null() {
        return FALSE;
    }
    let channels = reader.audio.channels();
    let mut chunk = vec![vec![0.0f32; count.min(READ_CHUNK)]; channels];
    let mut fine = true;
    let mut done = 0usize;
    while done < count {
        let n = (count - done).min(READ_CHUNK);
        for c in &mut chunk {
            c.truncate(n);
            c.fill(0.0);
        }
        // What lies before the recording is silence, like what lies after it.
        let at = position.saturating_add(i64::try_from(done).unwrap_or(i64::MAX));
        let lead = usize::try_from(at.saturating_neg().max(0)).unwrap_or(usize::MAX).min(n);
        if lead == 0 {
            fine &= reader.audio.read(at.unsigned_abs(), &mut chunk);
        } else if lead < n {
            let mut part = vec![vec![0.0f32; n - lead]; channels];
            fine &= reader.audio.read(0, &mut part);
            for (c, p) in chunk.iter_mut().zip(&part) {
                if let Some(d) = c.get_mut(lead..) {
                    d.copy_from_slice(p);
                }
            }
        }
        for (ch, samples) in chunk.iter().enumerate() {
            // SAFETY: one buffer per channel of the source, each with room for `count` samples of the kind the reader
            // was made for, as the protocol asks of the plugin.
            unsafe {
                let out = buffers.add(ch).read_unaligned();
                if out.is_null() {
                    continue;
                }
                if reader.doubles {
                    let out = out.cast::<f64>().add(done);
                    for (i, x) in samples.iter().enumerate() {
                        out.add(i).write_unaligned(f64::from(*x));
                    }
                } else {
                    std::ptr::copy_nonoverlapping(samples.as_ptr().cast::<u8>(), out.cast::<f32>().add(done).cast::<u8>(), n * size_of::<f32>());
                }
            }
        }
        done += n;
    }
    if fine { TRUE } else { FALSE }
}

static ARCHIVING: api::ArchivingControllerInterface = api::ArchivingControllerInterface {
    structSize: size_of::<api::ArchivingControllerInterface>(),
    getArchiveSize: Some(archive_size),
    readBytesFromArchive: Some(read_archive),
    writeBytesToArchive: Some(write_archive),
    notifyDocumentArchivingProgress: Some(progress),
    notifyDocumentUnarchivingProgress: Some(progress),
    getDocumentArchiveID: Some(archive_id),
};

unsafe extern "C" fn archive_size(_: Ref, archive: Ref) -> usize {
    // SAFETY: the archive given to `restoreObjectsFromArchive`, alive for that call.
    unsafe { archive.cast::<Archive>().as_ref() }.map_or(0, |a| lock(&a.data).len())
}

unsafe extern "C" fn read_archive(_: Ref, archive: Ref, position: usize, length: usize, buffer: *mut u8) -> Bool {
    // SAFETY: as above.
    let Some(a) = (unsafe { archive.cast::<Archive>().as_ref() }) else { return FALSE };
    let data = lock(&a.data);
    let Some(bytes) = position.checked_add(length).and_then(|end| data.get(position..end)) else { return FALSE };
    if length > 0 && !buffer.is_null() {
        // SAFETY: the plugin's buffer has room for `length` bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, length) };
    }
    TRUE
}

unsafe extern "C" fn write_archive(_: Ref, archive: Ref, position: usize, length: usize, buffer: *const u8) -> Bool {
    // SAFETY: the archive given to `storeObjectsToArchive`, alive for that call.
    let Some(a) = (unsafe { archive.cast::<Archive>().as_ref() }) else { return FALSE };
    let Some(end) = position.checked_add(length).filter(|e| *e <= MAX_ARCHIVE) else { return FALSE };
    if length == 0 {
        return TRUE;
    }
    if buffer.is_null() {
        return FALSE;
    }
    let mut data = lock(&a.data);
    if data.len() < end {
        data.resize(end, 0);
    }
    let Some(to) = data.get_mut(position..end) else { return FALSE };
    // SAFETY: the plugin's buffer holds `length` bytes; `to` is as long.
    unsafe { std::ptr::copy_nonoverlapping(buffer, to.as_mut_ptr(), length) };
    TRUE
}

unsafe extern "C" fn archive_id(_: Ref, archive: Ref) -> Str {
    // SAFETY: as in `archive_size`.
    unsafe { archive.cast::<Archive>().as_ref() }.map_or(std::ptr::null(), |a| a.id.as_ptr())
}

unsafe extern "C" fn progress(_: Ref, _: f32) {}

static CONTENT: api::ContentAccessControllerInterface = api::ContentAccessControllerInterface {
    structSize: size_of::<api::ContentAccessControllerInterface>(),
    isMusicalContextContentAvailable: Some(context_available),
    getMusicalContextContentGrade: Some(context_grade),
    createMusicalContextContentReader: Some(context_reader),
    isAudioSourceContentAvailable: Some(source_available),
    getAudioSourceContentGrade: Some(source_grade),
    createAudioSourceContentReader: Some(source_reader),
    getContentReaderEventCount: Some(event_count),
    getContentReaderDataForEvent: Some(event_data),
    destroyContentReader: Some(destroy_events),
};

unsafe extern "C" fn context_available(_: Ref, _: Ref, kind: i32) -> Bool {
    if matches!(kind, api::CONTENT_TEMPO | api::CONTENT_BAR_SIGNATURES) { TRUE } else { FALSE }
}

unsafe extern "C" fn context_grade(_: Ref, _: Ref, kind: i32) -> i32 {
    if matches!(kind, api::CONTENT_TEMPO | api::CONTENT_BAR_SIGNATURES) { api::GRADE_ADJUSTED } else { api::GRADE_INITIAL }
}

unsafe extern "C" fn context_reader(r: Ref, _: Ref, kind: i32, _range: *const api::ContentTimeRange) -> Ref {
    // SAFETY: our host reference.
    let Some(side) = (unsafe { side(r) }) else { return std::ptr::null_mut() };
    let tempo = lock(&side.tempo);
    let events = match kind {
        api::CONTENT_TEMPO => {
            Events::Tempo(tempo.0.iter().map(|t| api::ContentTempoEntry { timePosition: t.seconds, quarterPosition: t.quarters }).collect())
        }
        api::CONTENT_BAR_SIGNATURES => Events::Meters(
            tempo.1.iter().map(|m| api::ContentBarSignature { numerator: m.numerator, denominator: m.denominator, position: m.quarters }).collect(),
        ),
        _ => return std::ptr::null_mut(),
    };
    Box::into_raw(Box::new(events)).cast()
}

unsafe extern "C" fn source_available(_: Ref, _: Ref, _: i32) -> Bool {
    FALSE
}

unsafe extern "C" fn source_grade(_: Ref, _: Ref, _: i32) -> i32 {
    api::GRADE_INITIAL
}

unsafe extern "C" fn source_reader(_: Ref, _: Ref, _: i32, _: *const api::ContentTimeRange) -> Ref {
    std::ptr::null_mut()
}

unsafe extern "C" fn event_count(_: Ref, reader: Ref) -> i32 {
    // SAFETY: a live reader of `context_reader`.
    let n = match unsafe { reader.cast::<Events>().as_ref() } {
        Some(Events::Tempo(v)) => v.len(),
        Some(Events::Meters(v)) => v.len(),
        None => 0,
    };
    i32::try_from(n).unwrap_or(i32::MAX)
}

unsafe extern "C" fn event_data(_: Ref, reader: Ref, index: i32) -> *const c_void {
    let Ok(i) = usize::try_from(index) else { return std::ptr::null() };
    // SAFETY: as above; the event stays valid until the reader is destroyed.
    match unsafe { reader.cast::<Events>().as_ref() } {
        Some(Events::Tempo(v)) => v.get(i).map_or(std::ptr::null(), |e| (&raw const *e).cast()),
        Some(Events::Meters(v)) => v.get(i).map_or(std::ptr::null(), |e| (&raw const *e).cast()),
        None => std::ptr::null(),
    }
}

unsafe extern "C" fn destroy_events(_: Ref, reader: Ref) {
    if !reader.is_null() {
        // SAFETY: made by `context_reader`, destroyed once.
        drop(unsafe { Box::from_raw(reader.cast::<Events>()) });
    }
}

static UPDATES: api::ModelUpdateControllerInterface = api::ModelUpdateControllerInterface {
    structSize: size_of::<api::ModelUpdateControllerInterface>(),
    notifyAudioSourceAnalysisProgress: Some(analysis_progress),
    notifyAudioSourceContentChanged: Some(content_changed),
    notifyAudioModificationContentChanged: Some(content_changed),
    notifyPlaybackRegionContentChanged: Some(region_changed),
    notifyDocumentDataChanged: Some(document_changed),
};

unsafe extern "C" fn analysis_progress(r: Ref, source: Ref, state: i32, value: f32) {
    // SAFETY: the host reference of a source we made.
    let Some(source) = (unsafe { source.cast::<HostSource>().as_ref() }) else { return };
    // SAFETY: our host reference.
    if let Some(s) = unsafe { side(r) }.filter(|_| state == api::ANALYSIS_COMPLETED) {
        s.content.fetch_add(1, Ordering::AcqRel);
    }
    *lock(&source.analysis) = (state != api::ANALYSIS_COMPLETED).then(|| if state == api::ANALYSIS_STARTED { 0.0 } else { value.clamp(0.0, 1.0) });
}

unsafe extern "C" fn content_changed(r: Ref, _: Ref, _: *const api::ContentTimeRange, _: i32) {
    // SAFETY: our host reference.
    if let Some(s) = unsafe { side(r) } {
        s.content.fetch_add(1, Ordering::AcqRel);
        s.changed.store(true, Ordering::Release);
    }
}

/// A region also changes when we move it: what the plugin must store changed only if its modification did, which it
/// says separately.
unsafe extern "C" fn region_changed(r: Ref, _: Ref, _: *const api::ContentTimeRange, _: i32) {
    // SAFETY: our host reference.
    if let Some(s) = unsafe { side(r) } {
        s.content.fetch_add(1, Ordering::AcqRel);
    }
}

unsafe extern "C" fn document_changed(r: Ref) {
    // SAFETY: our host reference.
    if let Some(s) = unsafe { side(r) } {
        s.changed.store(true, Ordering::Release);
    }
}

static PLAYBACK: api::PlaybackControllerInterface = api::PlaybackControllerInterface {
    structSize: size_of::<api::PlaybackControllerInterface>(),
    requestStartPlayback: Some(start_playback),
    requestStopPlayback: Some(stop_playback),
    requestSetPlaybackPosition: Some(set_position),
    requestSetCycleRange: Some(set_cycle),
    requestEnableCycle: Some(enable_cycle),
};

/// # Safety
/// As [`side`].
unsafe fn request(r: Ref, what: AraRequest) {
    // SAFETY: the caller's promise.
    if let Some(s) = unsafe { side(r) } {
        s.request(what);
    }
}

unsafe extern "C" fn start_playback(r: Ref) {
    // SAFETY: our host reference.
    unsafe { request(r, AraRequest::Play) };
}

unsafe extern "C" fn stop_playback(r: Ref) {
    // SAFETY: our host reference.
    unsafe { request(r, AraRequest::Stop) };
}

unsafe extern "C" fn set_position(r: Ref, seconds: f64) {
    if seconds.is_finite() {
        // SAFETY: our host reference.
        unsafe { request(r, AraRequest::Locate(seconds)) };
    }
}

unsafe extern "C" fn set_cycle(r: Ref, start: f64, duration: f64) {
    if start.is_finite() && duration.is_finite() {
        // SAFETY: our host reference.
        unsafe { request(r, AraRequest::Cycle(start, duration)) };
    }
}

unsafe extern "C" fn enable_cycle(r: Ref, on: Bool) {
    // SAFETY: our host reference.
    unsafe { request(r, AraRequest::EnableCycle(on != FALSE)) };
}
