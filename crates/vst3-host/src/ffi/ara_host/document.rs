//! One track's document in the plugin, and the plugin instances bound to it.

use super::api;
use super::api::{FALSE, Ref, TRUE};
use super::c_string;
use super::host::{Archive, Factory, HostSide, HostSource, lock};
use crate::ara::archive::{Header, Stored, StoredClip};
use soundcraft_dsp::ara::{AraClip, AraNote, AraRequest, AraSource, AraTrack};
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, c_void};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

/// Calls a member of the plugin's document controller interface; `None` when it left it out.
macro_rules! call {
    ($c:expr, $f:ident $(, $a:expr)*) => {
        // SAFETY: a live controller, on its own thread (`Document`'s contract); the arguments live for the call.
        match unsafe { (&raw const (*$c.iface).$f).read_unaligned() } {
            // SAFETY: as above.
            Some(f) => Some(unsafe { f($c.r $(, $a)*) }),
            None => None,
        }
    };
}

/// What a plugin instance is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Plays the clips, and what the plugin's window auditions.
    Renderer,
    /// Shows the plugin's window.
    View,
}

impl Role {
    /// The role flags to bind an instance with.
    pub fn flags(self) -> i32 {
        match self {
            Role::Renderer => api::ROLE_PLAYBACK_RENDERER | api::ROLE_EDITOR_RENDERER,
            Role::View => api::ROLE_EDITOR_VIEW,
        }
    }

    /// Every role this host gives to some instance.
    pub fn known() -> i32 {
        api::ALL_ROLES
    }
}

/// What edits and regions are kept by: a clip, and the recording it plays. A clip given another recording (stretched,
/// processed) is a new one to the plugin, while renderers still play the old, and its old edits wait for an Undo.
type Key = (u64, u64);

fn key(c: &AraClip) -> Key {
    (c.id, c.source.id)
}

/// More notes than this in one clip are not shown.
const MAX_NOTES: i32 = 100_000;

/// A note as the plugin gave it, if its times are numbers.
fn read_note(n: api::ContentNote) -> Option<AraNote> {
    let (start, length, hz, level) = (n.startPosition, n.noteDuration, n.frequency, n.volume);
    let sane = start.is_finite() && length.is_finite() && length > 0.0;
    let pitch = (hz.is_finite() && hz > 0.0).then(|| 69.0 + 12.0 * (hz / 440.0).log2());
    sane.then(|| AraNote { start, length, pitch, level: if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 } })
}

/// The name the plugin stores a clip's edits under.
fn edit_name(k: Key) -> CString {
    c_string(&format!("clip-{}-{}", k.0, k.1))
}

/// The regions a renderer plays; the document keeps them alive while a renderer holds one of these.
type Lease = Arc<HashSet<Key>>;

/// A plugin instance bound to a document. Drop it with the instance, after which the document may free the regions it
/// played.
pub struct Bound {
    ext: *const api::PlugInExtensionInstance,
    /// Held, so the document outlives the instance.
    _doc: Arc<Controller>,
    clips: HashSet<u64>,
    /// Held, never read: the document sees which regions are in use.
    _lease: Lease,
}

// SAFETY: the extension is only called on the document's thread (`assign`, `select`); elsewhere a `Bound` just keeps the
// document alive.
unsafe impl Send for Bound {}

/// The plugin's document controller, destroyed with its last holder, on the thread that made it.
struct Controller {
    factory: Factory,
    r: Ref,
    iface: *const api::DocumentControllerInterface,
    host: Arc<HostSide>,
    /// The plugin keeps a pointer to it and to the callbacks it names.
    instance: Option<Box<api::DocumentControllerHostInstance>>,
    thread: ThreadId,
    /// The document's own objects, destroyed before the controller.
    objects: Mutex<Objects>,
}

// SAFETY: the plugin's controller is only called on `thread` ([`Document`] is made there and not `Send`-checked further:
// `Controller::on_thread` guards every call); the rest is behind mutexes.
unsafe impl Send for Controller {}
// SAFETY: as above.
unsafe impl Sync for Controller {}

/// Controllers whose last holder went on another thread (an instance dropped by the audio engine's cleanup), waiting for
/// their own.
static ORPHANS: Mutex<Vec<Orphan>> = Mutex::new(Vec::new());

struct Orphan {
    end: Ending,
    thread: ThreadId,
}

/// What it takes to destroy a controller.
struct Ending {
    factory: Factory,
    r: Ref,
    iface: *const api::DocumentControllerInterface,
    objects: Objects,
    _host: Arc<HostSide>,
    _instance: Option<Box<api::DocumentControllerHostInstance>>,
}

// SAFETY: only moved between threads; `run` is called on the controller's thread.
unsafe impl Send for Ending {}

#[derive(Default)]
struct Objects {
    context: Option<Ref>,
    sequence: Option<Ref>,
    sources: HashMap<u64, SourceObject>,
    edits: HashMap<Key, EditObject>,
    regions: HashMap<Key, RegionObject>,
}

struct SourceObject {
    r: Ref,
    host: Arc<HostSource>,
    identity: usize,
    /// The plugin may read it.
    open: bool,
    _id: CString,
}

/// A clip's edits (an ARA audio modification).
struct EditObject {
    r: Ref,
    stored: StoredClip,
    name: String,
    active: bool,
    _id: CString,
}

impl EditObject {
    /// Within a model edit; a deactivated modification has no region.
    fn set_active(&mut self, c: &Controller, on: bool) {
        if self.active != on {
            call!(c, deactivateAudioModificationForUndoHistory, self.r, if on { FALSE } else { TRUE });
            self.active = on;
        }
    }
}

struct RegionObject {
    r: Ref,
    clip: AraClip,
}

/// The clips with edits as they were before an update, and whether each was in use.
type Before = Vec<(bool, StoredClip)>;

/// The plugin's picture of one track. Use it on the thread that made it.
pub struct Document {
    c: Arc<Controller>,
    /// Live renderers' clips.
    leases: Vec<std::sync::Weak<HashSet<Key>>>,
    /// The clips to play, after the last [`Document::update`].
    playing: Vec<Key>,
    /// Clips that don't play now but keep their edits.
    parked: Vec<Key>,
    sample_rate: f64,
    track: Option<(String, i32, [u8; 3])>,
}

/// Splits clips, in timeline order, into as few lanes as it takes for none to overlap another of its lane.
pub fn lanes(clips: &[AraClip]) -> Vec<Vec<u64>> {
    let mut out: Vec<(i64, Vec<u64>)> = Vec::new();
    let mut sorted: Vec<&AraClip> = clips.iter().collect();
    sorted.sort_by_key(|c| (c.start, c.id));
    for c in sorted {
        let end = c.start.saturating_add(c.length);
        match out.iter_mut().find(|(busy, _)| *busy <= c.start) {
            Some((busy, ids)) => {
                *busy = end;
                ids.push(c.id);
            }
            None => out.push((end, vec![c.id])),
        }
    }
    out.into_iter().map(|(_, ids)| ids).collect()
}

/// What the plugin names one of our objects by when it calls us, where we never follow it: any value but null.
fn host_ref(id: u64) -> Ref {
    std::ptr::without_provenance_mut(usize::try_from(id).unwrap_or(usize::MAX).max(1))
}

fn color(c: [u8; 3]) -> api::Color {
    let part = |i: usize| f32::from(c.get(i).copied().unwrap_or(0)) / 255.0;
    api::Color { r: part(0), g: part(1), b: part(2) }
}

fn overlap(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.1.min(b.1) - a.0.max(b.0)
}

fn stored(c: &AraClip) -> StoredClip {
    let (from, to) = c.source_range();
    StoredClip { id: c.id, source: c.source.id, from, to }
}

impl Document {
    /// Makes an empty document for `factory`. `None` when the plugin refuses.
    pub fn new(factory: Factory, name: &str) -> Option<Document> {
        collect_documents();
        factory.open();
        let host = HostSide::new();
        let instance = Box::new(host.instance());
        let name = c_string(name);
        let props = api::DocumentProperties { structSize: size_of::<api::DocumentProperties>(), name: name.as_ptr() };
        let made = factory.read(|f| f.createDocumentControllerWithDocument).map_or(std::ptr::null(), |create| {
            // SAFETY: an initialized factory; `instance` is kept as long as the controller, `props` lives for the call.
            unsafe { create(&raw const *instance, &raw const props) }
        });
        if made.is_null() {
            factory.close();
            return None;
        }
        // SAFETY: the plugin returned a controller instance, valid until the controller is destroyed.
        let (r, iface) = unsafe {
            ((&raw const (*made).documentControllerRef).read_unaligned(), (&raw const (*made).documentControllerInterface).read_unaligned())
        };
        // Every generation this host speaks has the calls up to `storeObjectsToArchive`.
        // SAFETY: a non-null interface starts with its size.
        let complete = !iface.is_null()
            && api::has_field::<api::DocumentControllerInterface, _>(unsafe { (&raw const (*iface).structSize).read_unaligned() }, |i| unsafe {
                &raw const (*i).storeObjectsToArchive
            });
        if !complete {
            factory.close();
            return None;
        }
        let c = Controller { factory, r, iface, host, instance: Some(instance), thread: std::thread::current().id(), objects: Mutex::default() };
        let c = Arc::new(c);
        LIVE.with_borrow_mut(|all| all.push(Arc::downgrade(&c)));
        Some(Document { c, leases: Vec::new(), playing: Vec::new(), parked: Vec::new(), sample_rate: 48_000.0, track: None })
    }

    /// The reference a plugin format binds an instance with.
    pub fn controller(&self) -> *mut c_void {
        self.c.r
    }

    /// Takes the extension a plugin instance returned when it was bound to this document, for the clips `ids` (a
    /// renderer; before it is made active).
    ///
    /// # Safety
    /// `ext` is null or an `ARAPlugInExtensionInstance` of an instance bound to [`Document::controller`], valid until
    /// that instance is destroyed, which must not outlive the returned value's use of [`Bound::select`].
    pub unsafe fn bind(&mut self, ext: *const c_void, ids: &[u64]) -> Option<Bound> {
        let ext = ext.cast::<api::PlugInExtensionInstance>();
        // SAFETY: the caller's promise; the first member is the size.
        if ext.is_null()
            || !api::has_field::<api::PlugInExtensionInstance, _>(unsafe { (&raw const (*ext).structSize).read_unaligned() }, |e| unsafe {
                &raw const (*e).editorViewInterface
            })
        {
            return None;
        }
        let objects = lock(&self.c.objects);
        // SAFETY: as above.
        let (render, table) =
            unsafe { ((&raw const (*ext).playbackRendererRef).read_unaligned(), (&raw const (*ext).playbackRendererInterface).read_unaligned()) };
        // SAFETY: as above.
        let (edit, edit_table) =
            unsafe { ((&raw const (*ext).editorRendererRef).read_unaligned(), (&raw const (*ext).editorRendererInterface).read_unaligned()) };
        let mut held = HashSet::new();
        for id in self.playing.iter().filter(|k| ids.contains(&k.0)) {
            let Some(region) = objects.regions.get(id) else { continue };
            // SAFETY: an instance not yet active, on the document's thread; the region stays while `held` names it.
            if !table.is_null()
                && let Some(add) = unsafe { (&raw const (*table).addPlaybackRegion).read_unaligned() }
            {
                // SAFETY: as above.
                unsafe { add(render, region.r) };
                held.insert(*id);
            }
            // SAFETY: as above.
            if !edit_table.is_null()
                && let Some(add) = unsafe { (&raw const (*edit_table).addPlaybackRegion).read_unaligned() }
            {
                // SAFETY: as above.
                unsafe { add(edit, region.r) };
                held.insert(*id);
            }
        }
        drop(objects);
        let lease = Arc::new(held);
        self.leases.push(Arc::downgrade(&lease));
        let clips = lease.iter().map(|k| k.0).collect();
        Some(Bound { ext, _doc: Arc::clone(&self.c), clips, _lease: lease })
    }

    /// Whether the plugin can play `clip`: a stretched one needs a plugin that stretches.
    pub fn plays(&self, clip: &AraClip) -> bool {
        let sane = clip.length > 0 && clip.offset >= 0 && clip.stretch.is_finite() && clip.stretch > 0.0;
        sane && clip.source.audio.channels() > 0 && ((clip.stretch - 1.0).abs() < 1e-9 || self.c.factory.stretches())
    }

    /// Tells the plugin what the track holds. True when the clips it plays are no longer the same ones, so its renderers
    /// must be made anew (a clip that only moved, or was trimmed, plays on in the renderers there are).
    pub fn update(&mut self, track: &AraTrack) -> bool {
        self.sample_rate = if track.sample_rate.is_finite() && track.sample_rate > 0.0 { track.sample_rate } else { 48_000.0 };
        let clips: Vec<&AraClip> = track.clips.iter().filter(|c| self.plays(c)).collect();
        let c = Arc::clone(&self.c);
        let mut edit = Edit::new(&c);
        self.update_context(&mut edit, track);
        {
            let mut o = lock(&self.c.objects);
            // A clip cut in two is shorter by now, and its other half a new clip: what they were cut from is what tells
            // where the new one's edits are.
            let before: Before = o.edits.values().map(|e| (e.active, e.stored.clone())).collect();
            for clip in &clips {
                put_source(&self.c, &mut edit, &mut o, &clip.source, self.sample_rate);
                put_edit(&self.c, &mut edit, &mut o, clip, &before);
                put_region(&self.c, &mut edit, &mut o, clip, self.sample_rate);
            }
            for clip in track.parked.iter().filter(|c| c.source.audio.channels() > 0) {
                put_source(&self.c, &mut edit, &mut o, &clip.source, self.sample_rate);
                put_edit(&self.c, &mut edit, &mut o, clip, &before);
            }
        }
        let now: Vec<Key> = clips.iter().map(|c| key(c)).collect();
        let changed = now.len() != self.playing.len() || now.iter().collect::<HashSet<_>>() != self.playing.iter().collect::<HashSet<_>>();
        self.playing = now;
        self.parked = track.parked.iter().map(key).collect();
        self.drop_unused(&mut edit);
        edit.end();
        self.enable_access();
        self.c.host.content.fetch_add(1, Ordering::AcqRel);
        changed
    }

    /// The document's name, its tempo and meters, and the track.
    fn update_context(&mut self, edit: &mut Edit, track: &AraTrack) {
        let musical = (track.tempo.clone(), track.meters.clone());
        let fresh = {
            let mut now = lock(&self.c.host.tempo);
            let fresh = *now != musical;
            *now = musical;
            fresh
        };
        let mut o = lock(&self.c.objects);
        if let Some(context) = o.context {
            if fresh {
                edit.begin();
                call!(self.c, updateMusicalContextContent, context, std::ptr::null(), 0);
            }
        } else {
            edit.begin();
            let props = api::MusicalContextProperties {
                structSize: size_of::<api::MusicalContextProperties>(),
                name: std::ptr::null(),
                orderIndex: 0,
                color: std::ptr::null(),
            };
            o.context = call!(self.c, createMusicalContext, host_ref(1), &raw const props).filter(|r| !r.is_null());
        }
        let about = (track.name.clone(), track.order, track.color);
        if self.track.as_ref() == Some(&about) {
            return;
        }
        let (name, tint) = (c_string(&track.name), color(track.color));
        let props = api::RegionSequenceProperties {
            structSize: size_of::<api::RegionSequenceProperties>(),
            name: name.as_ptr(),
            orderIndex: track.order,
            musicalContextRef: o.context.unwrap_or(std::ptr::null_mut()),
            color: &raw const tint,
        };
        edit.begin();
        match o.sequence {
            Some(s) => {
                call!(self.c, updateRegionSequenceProperties, s, &raw const props);
            }
            None => o.sequence = call!(self.c, createRegionSequence, host_ref(2), &raw const props).filter(|r| !r.is_null()),
        }
        self.track = Some(about);
    }

    /// Frees the regions no clip and no renderer has any more, and puts their edits aside (they come back with their
    /// clip, on Undo).
    fn drop_unused(&mut self, edit: &mut Edit) {
        self.leases.retain(|l| l.strong_count() > 0);
        let held: HashSet<Key> =
            self.leases.iter().filter_map(std::sync::Weak::upgrade).flat_map(|l| l.iter().copied().collect::<Vec<_>>()).collect();
        let mut o = lock(&self.c.objects);
        let gone: Vec<Key> = o.regions.keys().filter(|id| !self.playing.contains(id) && !held.contains(id)).copied().collect();
        for id in gone {
            edit.begin();
            if let Some(region) = o.regions.remove(&id) {
                call!(self.c, destroyPlaybackRegion, region.r);
            }
        }
        let o = &mut *o;
        for (id, e) in &mut o.edits {
            if e.active && !self.playing.contains(id) && !self.parked.contains(id) && !o.regions.contains_key(id) {
                edit.begin();
                e.set_active(&self.c, false);
            }
        }
    }

    /// Main-thread time: the plugin's queued notifications, and the regions of renderers gone since.
    pub fn idle(&mut self) {
        let c = Arc::clone(&self.c);
        let mut edit = Edit::new(&c);
        self.drop_unused(&mut edit);
        edit.end();
        call!(self.c, notifyModelUpdates);
    }

    /// New recordings are closed to the plugin until it knows all about them.
    fn enable_access(&self) {
        let mut o = lock(&self.c.objects);
        for s in o.sources.values_mut().filter(|s| !s.open) {
            call!(self.c, enableAudioSourceSamplesAccess, s.r, TRUE);
            s.open = true;
        }
    }

    /// The clips of the last [`Document::update`] the plugin plays.
    pub fn playing(&self) -> Vec<u64> {
        self.playing.iter().map(|k| k.0).collect()
    }

    /// The clips selected in the session, for a view.
    pub fn select(&self, view: &Bound, ids: &[u64], range: Option<(f64, f64)>) {
        let o = lock(&self.c.objects);
        let regions: Vec<Ref> = self.playing.iter().filter(|k| ids.contains(&k.0)).filter_map(|k| o.regions.get(k)).map(|r| r.r).collect();
        let sequences: Vec<Ref> = o.sequence.into_iter().collect();
        let range = range.map(|(start, end)| api::ContentTimeRange { start, duration: (end - start).max(0.0) });
        let list = |v: &Vec<Ref>| if v.is_empty() { std::ptr::null() } else { v.as_ptr() };
        let s = api::ViewSelection {
            structSize: size_of::<api::ViewSelection>(),
            playbackRegionRefsCount: regions.len(),
            playbackRegionRefs: list(&regions),
            regionSequenceRefsCount: sequences.len(),
            regionSequenceRefs: list(&sequences),
            timeRange: range.as_ref().map_or(std::ptr::null(), |r| &raw const *r),
        };
        // SAFETY: a live instance bound to this document (`bind`), on its thread; the lists live for the call.
        unsafe {
            let (r, table) = ((&raw const (*view.ext).editorViewRef).read_unaligned(), (&raw const (*view.ext).editorViewInterface).read_unaligned());
            if !table.is_null()
                && let Some(notify) = (&raw const (*table).notifySelection).read_unaligned()
            {
                notify(r, &raw const s);
            }
        }
    }

    /// Whether the plugin's edits changed since the last call.
    pub fn take_changed(&self) -> bool {
        self.c.host.changed.swap(false, Ordering::AcqRel)
    }

    pub fn take_requests(&self) -> Vec<AraRequest> {
        std::mem::take(&mut *lock(&self.c.host.requests))
    }

    /// Goes up when the notes of a clip may be others.
    pub fn content(&self) -> u64 {
        self.c.host.content.load(Ordering::Acquire)
    }

    /// The notes the plugin finds in each clip it plays, where the clip plays them. Not within an edit.
    pub fn notes(&self) -> HashMap<u64, Vec<AraNote>> {
        let regions: Vec<(u64, Ref)> = {
            let o = lock(&self.c.objects);
            self.playing.iter().filter_map(|k| o.regions.get(k).map(|r| (k.0, r.r))).collect()
        };
        regions.into_iter().filter_map(|(clip, r)| Some((clip, self.notes_of(r)?))).collect()
    }

    fn notes_of(&self, region: Ref) -> Option<Vec<AraNote>> {
        let kind = api::CONTENT_NOTES;
        if call!(self.c, isPlaybackRegionContentAvailable, region, kind)? == FALSE {
            return None;
        }
        let reader = call!(self.c, createPlaybackRegionContentReader, region, kind, std::ptr::null()).filter(|r| !r.is_null())?;
        let count = call!(self.c, getContentReaderEventCount, reader).unwrap_or(0).clamp(0, MAX_NOTES);
        let mut notes = Vec::new();
        for i in 0..count {
            let Some(event) = call!(self.c, getContentReaderDataForEvent, reader, i).filter(|e| !e.is_null()) else { break };
            // SAFETY: for this kind of content an `ARAContentNote`, valid until the next call on the reader.
            notes.extend(read_note(unsafe { event.cast::<api::ContentNote>().read_unaligned() }));
        }
        call!(self.c, destroyContentReader, reader);
        Some(notes)
    }

    /// How far the running analyses are, 0..1 (the slowest); `None` with none running.
    pub fn analysis(&self) -> Option<f32> {
        let all = lock(&self.c.host.sources);
        all.values().filter_map(|s| *lock(&s.analysis)).reduce(f32::min)
    }

    /// Asks the plugin to analyse every recording it has not analysed yet, for what it says it can find.
    pub fn analyse(&self) {
        let types = self.c.factory.analyses();
        if types.is_empty() {
            return;
        }
        let o = lock(&self.c.objects);
        for s in o.sources.values() {
            let missing: Vec<i32> = types
                .iter()
                .copied()
                .filter(|t| call!(self.c, isAudioSourceContentAnalysisIncomplete, s.r, *t).is_some_and(|b| b != FALSE))
                .collect();
            if !missing.is_empty() {
                call!(self.c, requestAudioSourceContentAnalysis, s.r, missing.len(), missing.as_ptr());
            }
        }
    }

    /// The plugin's edits of the clips it plays, with `view`, the state of its window.
    pub fn save(&self, view: Vec<u8>) -> Option<Vec<u8>> {
        let o = lock(&self.c.objects);
        let mut playing: Vec<&EditObject> = self.playing.iter().chain(&self.parked).filter_map(|id| o.edits.get(id)).collect();
        playing.sort_by_key(|e| e.stored.id);
        let edits: Vec<Ref> = playing.iter().map(|e| e.r).collect();
        let used: HashSet<u64> = playing.iter().map(|e| e.stored.source).collect();
        let sources: Vec<Ref> = o.sources.iter().filter(|(id, _)| used.contains(id)).map(|(_, s)| s.r).collect();
        let clips = playing.iter().map(|e| e.stored.clone()).collect();
        let archive_id = self.c.factory.archive_id();
        let archive = Archive { data: Mutex::default(), id: c_string(&archive_id) };
        let filter = api::StoreObjectsFilter {
            structSize: size_of::<api::StoreObjectsFilter>(),
            documentData: TRUE,
            audioSourceRefsCount: sources.len(),
            audioSourceRefs: if sources.is_empty() { std::ptr::null() } else { sources.as_ptr() },
            audioModificationRefsCount: edits.len(),
            audioModificationRefs: if edits.is_empty() { std::ptr::null() } else { edits.as_ptr() },
        };
        let fine = call!(self.c, storeObjectsToArchive, (&raw const archive).cast_mut().cast::<c_void>(), &raw const filter);
        if fine.is_none_or(|f| f == FALSE) {
            log::warn!("{}: the plugin could not store its edits", self.c.factory.name());
            return None;
        }
        let document = std::mem::take(&mut *lock(&archive.data));
        Stored { header: Header { archive: archive_id, clips }, document, view }.encode()
    }

    /// Gives the plugin the edits [`Document::save`] stored, for the clips of `track`. A clip cut or copied from a
    /// stored one since starts from that one's edits. Then the document is as after [`Document::update`]. False when
    /// the state is damaged, of another plugin, or refused; the track is then unedited.
    pub fn restore(&mut self, state: &[u8], track: &AraTrack) -> bool {
        let Some(s) = Stored::decode(state) else {
            self.update(track);
            return false;
        };
        if !self.c.factory.reads_archive(&s.header.archive) {
            log::warn!("{}: can't read edits stored as {:?}", self.c.factory.name(), s.header.archive);
            self.update(track);
            return false;
        }
        // The archive restores objects by name, so every stored clip whose recording is still here must exist first,
        // also one that is no longer on the track: a new clip may take over its edits.
        let recordings: HashMap<u64, &AraSource> = track.clips.iter().chain(&track.parked).map(|c| (c.source.id, &c.source)).collect();
        let c = Arc::clone(&self.c);
        let mut edit = Edit::new(&c);
        self.sample_rate = track.sample_rate;
        self.update_context(&mut edit, track);
        {
            let mut o = lock(&self.c.objects);
            for c in &s.header.clips {
                let Some(source) = recordings.get(&c.source) else { continue };
                put_source(&self.c, &mut edit, &mut o, source, self.sample_rate);
                make_edit(&self.c, &mut edit, &mut o, c.clone(), "", None);
                if let Some(e) = o.edits.get_mut(&(c.id, c.source)).filter(|e| !e.active) {
                    edit.begin();
                    e.set_active(&self.c, true);
                }
            }
        }
        let archive = Archive { data: Mutex::new(s.document), id: c_string(&s.header.archive) };
        edit.begin();
        let fine = call!(self.c, restoreObjectsFromArchive, (&raw const archive).cast_mut().cast::<c_void>(), std::ptr::null());
        edit.end();
        self.update(track);
        // What the plugin says while it restores is not an edit.
        self.idle();
        self.take_changed();
        fine.is_some_and(|f| f != FALSE)
    }
}

/// A bracket of model edits, opened by the first one.
struct Edit<'a> {
    c: &'a Controller,
    open: bool,
}

impl Edit<'_> {
    fn new(c: &Controller) -> Edit<'_> {
        Edit { c, open: false }
    }

    fn begin(&mut self) {
        if !self.open {
            call!(self.c, beginEditing);
            self.open = true;
        }
    }

    fn end(&mut self) {
        if std::mem::take(&mut self.open) {
            call!(self.c, endEditing);
        }
    }
}

impl Drop for Edit<'_> {
    fn drop(&mut self) {
        self.end();
    }
}

fn put_source(c: &Controller, edit: &mut Edit, o: &mut Objects, s: &AraSource, rate: f64) {
    let identity = s.audio.identity();
    let id = c_string(&format!("source-{}", s.id));
    let name = c_string(&s.name);
    let now = api::AudioSourceProperties {
        structSize: size_of::<api::AudioSourceProperties>(),
        name: name.as_ptr(),
        persistentID: id.as_ptr(),
        sampleCount: i64::try_from(s.audio.frames()).unwrap_or(i64::MAX),
        sampleRate: rate,
        channelCount: i32::try_from(s.audio.channels()).unwrap_or(1),
        merits64BitSamples: FALSE,
        channelArrangementDataType: 0,
        channelArrangement: std::ptr::null(),
    };
    if let Some(had) = o.sources.get_mut(&s.id) {
        if had.identity == identity {
            return;
        }
        // The recording itself was edited: no reader may be open on the old one.
        call!(c, enableAudioSourceSamplesAccess, had.r, FALSE);
        *lock(&had.host.audio) = Arc::clone(&s.audio);
        had.identity = identity;
        had.open = false;
        edit.begin();
        call!(c, updateAudioSourceProperties, had.r, &raw const now);
        call!(c, updateAudioSourceContent, had.r, std::ptr::null(), 0);
        return;
    }
    let host = Arc::new(HostSource { audio: Mutex::new(Arc::clone(&s.audio)), analysis: Mutex::new(None) });
    edit.begin();
    let me = Arc::as_ptr(&host).cast_mut().cast::<c_void>();
    let Some(r) = call!(c, createAudioSource, me, &raw const now).filter(|r| !r.is_null()) else { return };
    lock(&c.host.sources).insert(s.id, Arc::clone(&host));
    o.sources.insert(s.id, SourceObject { r, host, identity, open: false, _id: id });
}

/// The edits of `clip`: its own, or a copy of those of the clip it was cut or copied from, or none.
fn put_edit(c: &Controller, edit: &mut Edit, o: &mut Objects, clip: &AraClip, before: &Before) {
    let now = stored(clip);
    if let Some(e) = o.edits.get_mut(&key(clip)) {
        if !e.active {
            edit.begin();
            e.set_active(c, true);
        }
        if e.name != clip.name {
            edit.begin();
            let (name, id) = (c_string(&clip.name), edit_name(key(clip)));
            let props = api::AudioModificationProperties {
                structSize: size_of::<api::AudioModificationProperties>(),
                name: name.as_ptr(),
                persistentID: id.as_ptr(),
            };
            call!(c, updateAudioModificationProperties, e.r, &raw const props);
            e.name.clone_from(&clip.name);
        }
        e.stored = now;
        return;
    }
    match origin_of(before, &now).filter(|id| o.edits.contains_key(id)) {
        Some(from) => {
            let (r, was_active) = o.edits.get_mut(&from).map_or((None, true), |e| {
                let was = e.active;
                edit.begin();
                e.set_active(c, true);
                (Some(e.r), was)
            });
            make_edit(c, edit, o, now, &clip.name, r);
            if !was_active && let Some(e) = o.edits.get_mut(&from) {
                e.set_active(c, false);
            }
        }
        None => {
            let carried = carry_over(c, &now);
            make_edit(c, edit, o, now.clone(), &clip.name, None);
            if let Some((from, archive)) = carried {
                edit.begin();
                take_over(c, &archive, &from, &now);
            }
        }
    }
}

/// The clip of this document whose edits a new clip starts from: the one it was cut or copied from, as far as the parts
/// of the recording they play tell. One on the track comes before one that left it.
fn origin_of(before: &Before, new: &StoredClip) -> Option<Key> {
    before
        .iter()
        .filter(|(_, e)| e.source == new.source)
        .map(|(active, e)| (*active, overlap((e.from, e.to), (new.from, new.to)), (e.id, e.source)))
        .filter(|(_, shared, _)| *shared > 0.0)
        .max_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)))
        .map(|(.., id)| id)
}

thread_local! {
    /// The live documents of this thread, so a clip moved or copied to another track takes its edits along.
    static LIVE: std::cell::RefCell<Vec<std::sync::Weak<Controller>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The edits, in another track's document of the same plugin, of the clip `new` is: the same clip, or a copy that plays
/// the same part of the same recording. As an archive of just those edits.
fn carry_over(c: &Controller, new: &StoredClip) -> Option<(StoredClip, Archive)> {
    let others: Vec<Arc<Controller>> = LIVE.with_borrow_mut(|all| {
        all.retain(|w| w.strong_count() > 0);
        all.iter().filter_map(std::sync::Weak::upgrade).filter(|o| !std::ptr::eq(Arc::as_ptr(o), c) && o.factory.same(&c.factory)).collect()
    });
    let same_part = |e: &StoredClip| (e.from - new.from).abs() < 1.0 && (e.to - new.to).abs() < 1.0;
    for other in others {
        let mut o = lock(&other.objects);
        let o = &mut *o;
        let Some(source) = o.sources.get(&new.source).map(|s| s.r) else { continue };
        let found = o.edits.values_mut().filter(|e| e.stored.source == new.source && (e.stored.id == new.id || same_part(&e.stored)));
        let Some(e) = found.max_by_key(|e| (e.stored.id == new.id, e.active, e.stored.id)) else { continue };
        let was = e.active;
        if !was {
            let mut edit = Edit::new(&other);
            edit.begin();
            e.set_active(&other, true);
        }
        let archive = Archive { data: Mutex::default(), id: c_string(&c.factory.archive_id()) };
        let filter = api::StoreObjectsFilter {
            structSize: size_of::<api::StoreObjectsFilter>(),
            documentData: FALSE,
            audioSourceRefsCount: 1,
            audioSourceRefs: &raw const source,
            audioModificationRefsCount: 1,
            audioModificationRefs: &raw const e.r,
        };
        let fine = call!(other, storeObjectsToArchive, (&raw const archive).cast_mut().cast::<c_void>(), &raw const filter);
        let from = e.stored.clone();
        if !was {
            let mut edit = Edit::new(&other);
            edit.begin();
            e.set_active(&other, false);
        }
        if fine.is_some_and(|f| f != FALSE) {
            return Some((from, archive));
        }
    }
    None
}

/// Gives `new`'s edits what `archive` holds for `from` (within a model edit).
fn take_over(c: &Controller, archive: &Archive, from: &StoredClip, new: &StoredClip) {
    let source = c_string(&format!("source-{}", new.source));
    let (was, now) = (edit_name((from.id, from.source)), edit_name((new.id, new.source)));
    let (source, was, now) = (source.as_ptr(), was.as_ptr(), now.as_ptr());
    let filter = api::RestoreObjectsFilter {
        structSize: size_of::<api::RestoreObjectsFilter>(),
        documentData: FALSE,
        audioSourceIDsCount: 1,
        audioSourceArchiveIDs: &raw const source,
        audioSourceCurrentIDs: &raw const source,
        audioModificationIDsCount: 1,
        audioModificationArchiveIDs: &raw const was,
        audioModificationCurrentIDs: &raw const now,
    };
    if call!(c, restoreObjectsFromArchive, std::ptr::from_ref(archive).cast_mut().cast::<c_void>(), &raw const filter).is_none_or(|f| f == FALSE) {
        log::warn!("{}: a clip's edits could not follow it to its new track", c.factory.name());
    }
}

fn make_edit(c: &Controller, edit: &mut Edit, o: &mut Objects, clip: StoredClip, name: &str, origin: Option<Ref>) {
    let id = (clip.id, clip.source);
    if o.edits.contains_key(&id) {
        return;
    }
    let Some(source) = o.sources.get(&clip.source).map(|s| s.r) else { return };
    let (title, stored_as) = (c_string(name), edit_name(id));
    let props = api::AudioModificationProperties {
        structSize: size_of::<api::AudioModificationProperties>(),
        name: title.as_ptr(),
        persistentID: stored_as.as_ptr(),
    };
    edit.begin();
    let me = host_ref(clip.id);
    let r = match origin {
        Some(from) => call!(c, cloneAudioModification, from, me, &raw const props),
        None => call!(c, createAudioModification, source, me, &raw const props),
    };
    if let Some(r) = r.filter(|r| !r.is_null()) {
        o.edits.insert(id, EditObject { r, stored: clip, name: name.to_owned(), active: true, _id: stored_as });
    }
}

fn put_region(c: &Controller, edit: &mut Edit, o: &mut Objects, clip: &AraClip, rate: f64) {
    let (Some(e), Some(sequence)) = (o.edits.get(&key(clip)).map(|e| e.r), o.sequence) else { return };
    let same = |a: &AraClip| {
        (a.offset, a.start, a.length, a.color, &a.name) == (clip.offset, clip.start, clip.length, clip.color, &clip.name)
            && (a.stretch - clip.stretch).abs() < 1e-12
    };
    if o.regions.get(&key(clip)).is_some_and(|r| same(&r.clip)) {
        return;
    }
    let (from, to) = clip.source_range();
    let (name, tint) = (c_string(&clip.name), clip.color.map(color));
    let props = api::PlaybackRegionProperties {
        structSize: size_of::<api::PlaybackRegionProperties>(),
        transformationFlags: if (clip.stretch - 1.0).abs() < 1e-9 { 0 } else { api::TRANSFORM_TIMESTRETCH },
        startInModificationTime: from / rate,
        durationInModificationTime: (to - from) / rate,
        startInPlaybackTime: clip.start as f64 / rate,
        durationInPlaybackTime: clip.length as f64 / rate,
        musicalContextRef: std::ptr::null_mut(),
        regionSequenceRef: sequence,
        name: name.as_ptr(),
        color: tint.as_ref().map_or(std::ptr::null(), |t| &raw const *t),
    };
    edit.begin();
    if let Some(r) = o.regions.get_mut(&key(clip)) {
        call!(c, updatePlaybackRegionProperties, r.r, &raw const props);
        r.clip = clip.clone();
    } else if let Some(r) = call!(c, createPlaybackRegion, e, host_ref(clip.id), &raw const props).filter(|r| !r.is_null()) {
        o.regions.insert(key(clip), RegionObject { r, clip: clip.clone() });
    }
}

impl Bound {
    /// The clips this instance renders.
    pub fn clips(&self) -> &HashSet<u64> {
        &self.clips
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        let end = Ending {
            factory: self.factory,
            r: self.r,
            iface: self.iface,
            objects: std::mem::take(&mut *lock(&self.objects)),
            _host: Arc::clone(&self.host),
            _instance: self.instance.take(),
        };
        if std::thread::current().id() == self.thread {
            end.run();
        } else {
            lock(&ORPHANS).push(Orphan { end, thread: self.thread });
        }
    }
}

impl Ending {
    /// Destroys the document's objects, inside out, and then the controller. On the controller's thread.
    fn run(mut self) {
        call!(self, beginEditing);
        for (_, r) in self.objects.regions.drain() {
            call!(self, destroyPlaybackRegion, r.r);
        }
        for (_, e) in self.objects.edits.drain() {
            call!(self, destroyAudioModification, e.r);
        }
        for (_, s) in self.objects.sources.drain() {
            call!(self, destroyAudioSource, s.r);
        }
        if let Some(s) = self.objects.sequence.take() {
            call!(self, destroyRegionSequence, s);
        }
        if let Some(m) = self.objects.context.take() {
            call!(self, destroyMusicalContext, m);
        }
        call!(self, endEditing);
        call!(self, destroyDocumentController);
        self.factory.close();
    }
}

/// Destroys the documents whose last user went away on another thread. Call now and then on the UI thread.
pub fn collect_documents() {
    let here = std::thread::current().id();
    let mine: Vec<Orphan> = {
        let mut all = lock(&ORPHANS);
        let (mine, others) = std::mem::take(&mut *all).into_iter().partition(|o| o.thread == here);
        *all = others;
        mine
    };
    for o in mine {
        o.end.run();
    }
}
