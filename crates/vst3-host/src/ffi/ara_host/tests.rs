//! A document driven against a plugin made here, whose edits are a gain per audio modification: what keeps a clip's
//! edits with it through cuts, copies, other tracks, Undo and a saved session, and what an ARA plugin may count on.

use super::api::{self, FALSE, Ref, Str, TRUE};
use super::{Bound, Document, Factory, lanes, read_string};
use soundcraft_dsp::ara::{AraAudio, AraClip, AraMeter, AraSource, AraTempo, AraTrack};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::sync::Arc;

struct Edits {
    name: String,
    gain: f64,
    active: bool,
}

/// Everything the plugin was told, over all its documents on this thread.
#[derive(Default)]
struct Fake {
    last: usize,
    host: Option<api::DocumentControllerHostInstance>,
    /// The documents being edited.
    editing: BTreeSet<usize>,
    edits: BTreeMap<usize, Edits>,
    /// The modification each region plays.
    regions: BTreeMap<usize, usize>,
    /// Regions given to the instance bound last.
    assigned: Vec<usize>,
    /// Regions a renderer still plays: destroying one breaks the protocol.
    rendering: BTreeSet<usize>,
    selected: Vec<usize>,
    documents: usize,
    readers: usize,
    violations: Vec<String>,
}

impl Fake {
    fn make(&mut self) -> usize {
        self.last += 1;
        self.last
    }

    fn check(&mut self, ok: bool, what: &str) {
        if !ok {
            self.violations.push(what.to_owned());
        }
    }
}

thread_local! {
    static FAKE: RefCell<Fake> = RefCell::default();
    /// One plugin for all documents of a test: edits only move between documents of one plugin.
    static FACTORY: *const c_void = factory_of(api::API_2_0_FINAL, api::API_2_3_FINAL, c"test.archive".as_ptr());
}

fn fake<T>(f: impl FnOnce(&mut Fake) -> T) -> T {
    FAKE.with_borrow_mut(f)
}

fn to_ref(id: usize) -> Ref {
    std::ptr::without_provenance_mut(id)
}

unsafe extern "C" fn create_document(
    host: *const api::DocumentControllerHostInstance,
    _: *const api::DocumentProperties,
) -> *const api::DocumentControllerInstance {
    // SAFETY: the host's instance, valid for the call; the tables it names are statics.
    let host = unsafe { host.read_unaligned() };
    let id = fake(|f| {
        f.host = Some(host);
        f.documents += 1;
        f.make()
    });
    let made = api::DocumentControllerInstance {
        structSize: size_of::<api::DocumentControllerInstance>(),
        documentControllerRef: to_ref(id),
        documentControllerInterface: Box::leak(Box::new(controller())),
    };
    Box::leak(Box::new(made))
}

unsafe extern "C" fn destroy_document(_: Ref) {
    fake(|f| f.documents -= 1);
}

unsafe extern "C" fn begin(c: Ref) {
    fake(|f| {
        let fresh = f.editing.insert(c as usize);
        f.check(fresh, "edits begun twice");
    });
}

unsafe extern "C" fn end(c: Ref) {
    fake(|f| {
        let begun = f.editing.remove(&(c as usize));
        f.check(begun, "edits ended before they began");
    });
}

unsafe extern "C" fn create_context(_: Ref, _: Ref, _: *const api::MusicalContextProperties) -> Ref {
    to_ref(fake(Fake::make))
}

unsafe extern "C" fn create_sequence(_: Ref, _: Ref, _: *const api::RegionSequenceProperties) -> Ref {
    to_ref(fake(Fake::make))
}

unsafe extern "C" fn create_source(_: Ref, _: Ref, _: *const api::AudioSourceProperties) -> Ref {
    to_ref(fake(Fake::make))
}

unsafe extern "C" fn create_edits(c: Ref, _: Ref, _: Ref, p: *const api::AudioModificationProperties) -> Ref {
    // SAFETY: the host's properties, valid for the call.
    let name = unsafe { read_string((&raw const (*p).persistentID).read_unaligned()) };
    to_ref(fake(|f| {
        f.check(f.editing.contains(&(c as usize)), "modification created outside an edit");
        let id = f.make();
        f.edits.insert(id, Edits { name, gain: 1.0, active: true });
        id
    }))
}

unsafe extern "C" fn clone_edits(c: Ref, from: Ref, host: Ref, p: *const api::AudioModificationProperties) -> Ref {
    // SAFETY: passed on as given.
    let new = unsafe { create_edits(c, std::ptr::null_mut(), host, p) };
    fake(|f| {
        let (gain, active) = f.edits.get(&(from as usize)).map_or((1.0, false), |e| (e.gain, e.active));
        f.check(active, "cloned from a deactivated modification");
        if let Some(e) = f.edits.get_mut(&(new as usize)) {
            e.gain = gain;
        }
    });
    new
}

unsafe extern "C" fn deactivate_edits(_: Ref, r: Ref, off: i32) {
    fake(|f| {
        let played = f.regions.values().any(|m| *m == r as usize);
        f.check(off == FALSE || !played, "deactivated a modification with a region");
        if let Some(e) = f.edits.get_mut(&(r as usize)) {
            e.active = off == FALSE;
        }
    });
}

unsafe extern "C" fn destroy_edits(_: Ref, r: Ref) {
    fake(|f| f.edits.remove(&(r as usize)));
}

unsafe extern "C" fn create_region(_: Ref, edits: Ref, _: Ref, _: *const api::PlaybackRegionProperties) -> Ref {
    to_ref(fake(|f| {
        let active = f.edits.get(&(edits as usize)).is_some_and(|e| e.active);
        f.check(active, "region of a deactivated modification");
        let id = f.make();
        f.regions.insert(id, edits as usize);
        id
    }))
}

unsafe extern "C" fn destroy_region(_: Ref, r: Ref) {
    fake(|f| {
        f.check(!f.rendering.contains(&(r as usize)), "destroyed a region a renderer plays");
        f.regions.remove(&(r as usize));
    });
}

/// The archive: `name gain` lines.
unsafe extern "C" fn store(_: Ref, archive: Ref, filter: *const api::StoreObjectsFilter) -> i32 {
    // SAFETY: the host's filter and its arrays, valid for the call.
    let wanted: Vec<usize> = unsafe {
        let n = (&raw const (*filter).audioModificationRefsCount).read_unaligned();
        let all = (&raw const (*filter).audioModificationRefs).read_unaligned();
        (0..n).map(|i| *all.add(i) as usize).collect()
    };
    let (host, data) = fake(|f| {
        let lines = wanted.iter().filter_map(|id| f.edits.get(id)).map(|e| format!("{} {}\n", e.name, e.gain)).collect::<String>();
        (f.host, lines)
    });
    let Some(host) = host else { return FALSE };
    // SAFETY: the host's own table and reference.
    unsafe {
        let write = (&raw const (*{ host.archivingControllerInterface }).writeBytesToArchive).read_unaligned();
        write.map_or(FALSE, |w| w(host.archivingControllerHostRef, archive, 0, data.len(), data.as_ptr()))
    }
}

unsafe extern "C" fn restore(_: Ref, archive: Ref, filter: *const api::RestoreObjectsFilter) -> i32 {
    let Some(host) = fake(|f| f.host) else { return FALSE };
    // SAFETY: as in `store`.
    let data = unsafe {
        let table = host.archivingControllerInterface;
        let (Some(size), Some(read)) =
            ((&raw const (*table).getArchiveSize).read_unaligned(), (&raw const (*table).readBytesFromArchive).read_unaligned())
        else {
            return FALSE;
        };
        let mut data = vec![0_u8; size(host.archivingControllerHostRef, archive)];
        if read(host.archivingControllerHostRef, archive, 0, data.len(), data.as_mut_ptr()) == FALSE {
            return FALSE;
        }
        data
    };
    // A filter restores the modifications it lists, under the names they have here.
    // SAFETY: null, or the host's filter and its arrays, valid for the call.
    let names: Option<Vec<(String, String)>> = (!filter.is_null()).then(|| unsafe {
        let n = (&raw const (*filter).audioModificationIDsCount).read_unaligned();
        let (was, now) = (
            (&raw const (*filter).audioModificationArchiveIDs).read_unaligned(),
            (&raw const (*filter).audioModificationCurrentIDs).read_unaligned(),
        );
        (0..n).map(|i| (read_string(*was.add(i)), read_string(if now.is_null() { *was.add(i) } else { *now.add(i) }))).collect()
    });
    for line in String::from_utf8_lossy(&data).lines() {
        let Some((name, gain)) = line.split_once(' ') else { return FALSE };
        let name = match &names {
            Some(all) => all.iter().find(|(was, _)| was == name).map(|(_, now)| now.as_str()),
            None => Some(name),
        };
        let gain: f64 = gain.parse().unwrap_or(1.0);
        fake(|f| f.edits.values_mut().filter(|e| Some(e.name.as_str()) == name).for_each(|e| e.gain = gain));
    }
    TRUE
}

unsafe extern "C" fn has_notes(_: Ref, region: Ref, kind: i32) -> i32 {
    fake(|f| f.check(f.regions.contains_key(&(region as usize)), "asked about a region that is gone"));
    if kind == api::CONTENT_NOTES { TRUE } else { FALSE }
}

unsafe extern "C" fn read_notes(_: Ref, region: Ref, _: i32, _: *const api::ContentTimeRange) -> Ref {
    fake(|f| f.readers += 1);
    region
}

unsafe extern "C" fn count_notes(_: Ref, _: Ref) -> i32 {
    3
}

/// A note of A at one second, a drum hit, and one with no sensible time.
unsafe extern "C" fn note_at(_: Ref, _: Ref, i: i32) -> *const c_void {
    static NOTES: [api::ContentNote; 3] = [note(440.0, 1.0), note(0.0, 2.0), note(440.0, f64::NAN)];
    NOTES.get(usize::try_from(i).unwrap_or(9)).map_or(std::ptr::null(), |n| (&raw const *n).cast())
}

const fn note(frequency: f32, start: f64) -> api::ContentNote {
    api::ContentNote { frequency, pitchNumber: 69, volume: 0.5, startPosition: start, attackDuration: 0.0, noteDuration: 0.25, signalDuration: 0.5 }
}

unsafe extern "C" fn end_notes(_: Ref, _: Ref) {
    fake(|f| f.readers -= 1);
}

#[test]
fn the_notes_of_each_clip_are_read_and_the_readers_given_back() {
    let mut doc = document();
    doc.update(&track(vec![clip(1, 1, 0, 0, 48_000), clip(2, 1, 0, 96_000, 48_000)]));
    let before = doc.content();
    let notes = doc.notes();
    assert_eq!(notes.len(), 2);
    let read: Vec<_> = notes[&2].iter().map(|n| (n.start, n.length, n.pitch, n.level)).collect();
    assert_eq!(read, [(1.0, 0.25, Some(69.0), 0.5), (2.0, 0.25, None, 0.5)]);
    assert_eq!(fake(|f| f.readers), 0);
    doc.update(&track(vec![clip(1, 1, 0, 4_800, 48_000)]));
    assert_ne!(doc.content(), before, "a moved clip plays its notes elsewhere");
    assert_eq!(doc.notes().len(), 1);
    fake(|f| assert!(f.violations.is_empty(), "{:?}", f.violations));
}

fn controller() -> api::DocumentControllerInterface {
    // SAFETY: a table of optional functions and pointers, for all of which zero is `None` or null.
    let empty: api::DocumentControllerInterface = unsafe { std::mem::zeroed() };
    api::DocumentControllerInterface {
        structSize: size_of::<api::DocumentControllerInterface>(),
        destroyDocumentController: Some(destroy_document),
        beginEditing: Some(begin),
        endEditing: Some(end),
        createMusicalContext: Some(create_context),
        createRegionSequence: Some(create_sequence),
        createAudioSource: Some(create_source),
        createAudioModification: Some(create_edits),
        cloneAudioModification: Some(clone_edits),
        deactivateAudioModificationForUndoHistory: Some(deactivate_edits),
        destroyAudioModification: Some(destroy_edits),
        createPlaybackRegion: Some(create_region),
        destroyPlaybackRegion: Some(destroy_region),
        restoreObjectsFromArchive: Some(restore),
        storeObjectsToArchive: Some(store),
        isPlaybackRegionContentAvailable: Some(has_notes),
        createPlaybackRegionContentReader: Some(read_notes),
        getContentReaderEventCount: Some(count_notes),
        getContentReaderDataForEvent: Some(note_at),
        destroyContentReader: Some(end_notes),
        ..empty
    }
}

fn factory_of(lowest: i32, highest: i32, archive: Str) -> *const c_void {
    let f = api::Factory {
        structSize: size_of::<api::Factory>(),
        lowestSupportedApiGeneration: lowest,
        highestSupportedApiGeneration: highest,
        factoryID: c"test".as_ptr(),
        initializeARAWithConfiguration: None,
        uninitializeARA: None,
        plugInName: c"Test".as_ptr(),
        manufacturerName: c"".as_ptr(),
        informationURL: c"".as_ptr(),
        version: c"1".as_ptr(),
        createDocumentControllerWithDocument: Some(create_document),
        documentArchiveID: archive,
        compatibleDocumentArchiveIDsCount: 0,
        compatibleDocumentArchiveIDs: std::ptr::null(),
        analyzeableContentTypesCount: 0,
        analyzeableContentTypes: std::ptr::null(),
        supportedPlaybackTransformationFlags: 0,
        supportsStoringAudioFileChunks: FALSE,
    };
    (Box::leak(Box::new(f)) as *const api::Factory).cast()
}

fn document() -> Document {
    // SAFETY: a leaked factory.
    let f = unsafe { Factory::from_raw(FACTORY.with(|f| *f)) };
    Document::new(f.expect("a complete factory"), "Song").expect("a document")
}

struct Tone;

impl AraAudio for Tone {
    fn frames(&self) -> u64 {
        480_000
    }
    fn channels(&self) -> usize {
        1
    }
    fn identity(&self) -> usize {
        1
    }
    fn read(&self, _: u64, out: &mut [Vec<f32>]) -> bool {
        out.iter_mut().flatten().for_each(|x| *x = 0.5);
        true
    }
}

fn clip(id: u64, source: u64, offset: i64, start: i64, length: i64) -> AraClip {
    let source = AraSource { id: source, name: "Take".into(), audio: Arc::new(Tone) };
    AraClip { id, name: format!("Clip {id}"), source, offset, start, length, stretch: 1.0, color: None }
}

fn track(clips: Vec<AraClip>) -> AraTrack {
    AraTrack {
        session: "Song".into(),
        name: "Voice".into(),
        order: 0,
        color: [1, 2, 3],
        sample_rate: 48_000.0,
        clips,
        parked: Vec::new(),
        tempo: vec![AraTempo { seconds: 0.0, quarters: 0.0 }, AraTempo { seconds: 1.0, quarters: 2.0 }],
        meters: vec![AraMeter { quarters: 0.0, numerator: 4, denominator: 4 }],
    }
}

/// The gains of the active modifications of clip `id`, over all documents.
fn gains(id: u64) -> Vec<f64> {
    fake(|f| f.edits.values().filter(|e| e.active && e.name.starts_with(&format!("clip-{id}-"))).map(|e| e.gain).collect())
}

/// An edit made in the plugin's window.
fn set_gain(id: u64, gain: f64) {
    fake(|f| f.edits.values_mut().filter(|e| e.name.starts_with(&format!("clip-{id}-"))).for_each(|e| e.gain = gain));
}

unsafe extern "C" fn add_region(_: Ref, region: Ref) {
    fake(|f| f.assigned.push(region as usize));
}

unsafe extern "C" fn select(_: Ref, s: *const api::ViewSelection) {
    // SAFETY: the host's selection and its array, valid for the call.
    let all = unsafe {
        let (n, refs) = ((&raw const (*s).playbackRegionRefsCount).read_unaligned(), (&raw const (*s).playbackRegionRefs).read_unaligned());
        (0..n).map(|i| *refs.add(i) as usize).collect()
    };
    fake(|f| f.selected = all);
}

/// Binds a new instance that renders `ids`.
fn bind(d: &mut Document, ids: &[u64]) -> Bound {
    fake(|f| f.assigned.clear());
    let ext = api::PlugInExtensionInstance {
        structSize: size_of::<api::PlugInExtensionInstance>(),
        _deprecatedRef: std::ptr::null_mut(),
        _deprecatedInterface: std::ptr::null(),
        playbackRendererRef: to_ref(1),
        playbackRendererInterface: Box::leak(Box::new(api::PlaybackRendererInterface {
            structSize: size_of::<api::PlaybackRendererInterface>(),
            addPlaybackRegion: Some(add_region),
            removePlaybackRegion: None,
        })),
        editorRendererRef: std::ptr::null_mut(),
        editorRendererInterface: std::ptr::null(),
        editorViewRef: to_ref(2),
        editorViewInterface: Box::leak(Box::new(api::EditorViewInterface {
            structSize: size_of::<api::EditorViewInterface>(),
            notifySelection: Some(select),
            notifyHideRegionSequences: None,
        })),
    };
    let ext: *const api::PlugInExtensionInstance = Box::leak(Box::new(ext));
    // SAFETY: a leaked extension of an instance of this thread.
    let bound = unsafe { d.bind(ext.cast(), ids) }.expect("an extension");
    fake(|f| f.rendering.extend(f.assigned.clone()));
    bound
}

fn no_violations() {
    fake(|f| assert!(f.violations.is_empty(), "{:?}", f.violations));
}

#[test]
fn a_plugin_of_an_unknown_generation_or_without_an_archive_is_refused() {
    // SAFETY: null and leaked factories.
    unsafe {
        assert!(Factory::from_raw(std::ptr::null()).is_none());
        assert!(Factory::from_raw(factory_of(7, 9, c"a".as_ptr())).is_none(), "newer than this host");
        assert!(Factory::from_raw(factory_of(1, 3, c"a".as_ptr())).is_none(), "ARA 1");
        assert!(Factory::from_raw(factory_of(4, 6, std::ptr::null())).is_none());
        assert!(Factory::from_raw(factory_of(4, 4, c"a".as_ptr())).is_some());
    }
}

#[test]
fn both_halves_of_a_cut_clip_keep_its_edits() {
    let mut d = document();
    assert!(d.update(&track(vec![clip(1, 10, 0, 0, 1000)])));
    set_gain(1, 0.5);
    assert!(d.update(&track(vec![clip(1, 10, 0, 0, 400), clip(2, 10, 400, 400, 600)])), "a new clip needs new renderers");
    assert_eq!((gains(1), gains(2)), (vec![0.5], vec![0.5]));
    assert!(!d.update(&track(vec![clip(1, 10, 0, 0, 400), clip(2, 10, 400, 5000, 600)])), "a moved clip does not");
    no_violations();
}

#[test]
fn another_part_of_the_recording_or_another_recording_starts_unedited() {
    let mut d = document();
    d.update(&track(vec![clip(1, 10, 0, 0, 1000)]));
    set_gain(1, 0.5);
    d.update(&track(vec![clip(1, 10, 0, 0, 1000), clip(2, 10, 1000, 1000, 1000), clip(3, 11, 0, 2000, 1000)]));
    assert_eq!((gains(1), gains(2), gains(3)), (vec![0.5], vec![1.0], vec![1.0]));
    no_violations();
}

#[test]
fn a_removed_clip_comes_back_with_its_edits() {
    let mut d = document();
    let both = track(vec![clip(1, 10, 0, 0, 1000), clip(2, 11, 0, 1000, 1000)]);
    d.update(&both);
    set_gain(2, 0.25);
    d.update(&track(vec![clip(1, 10, 0, 0, 1000)]));
    assert!(gains(2).is_empty(), "deactivated while it is off the track");
    d.update(&both);
    assert_eq!(gains(2), [0.25]);
    no_violations();
}

/// Time-stretched or processed audio is a new recording under the same clip, while the renderers still play the old.
#[test]
fn a_clip_given_another_recording_leaves_the_one_that_plays_alone() {
    let mut d = document();
    d.update(&track(vec![clip(1, 10, 0, 0, 1000)]));
    set_gain(1, 0.5);
    let old = bind(&mut d, &[1]);
    assert!(d.update(&track(vec![clip(1, 11, 0, 0, 1000)])));
    let new = bind(&mut d, &[1]);
    assert_eq!(new.clips().iter().copied().collect::<Vec<_>>(), [1]);
    fake(|f| {
        assert_eq!(f.regions.len(), 2, "the old one is still played");
        f.rendering = f.assigned.iter().copied().collect();
    });
    drop(old);
    d.idle();
    fake(|f| assert_eq!(f.regions.len(), 1, "gone with its renderer"));
    d.update(&track(vec![clip(1, 10, 0, 0, 1000)]));
    assert_eq!(gains(1).first(), Some(&0.5), "Undo brings the edits back");
    no_violations();
}

#[test]
fn edits_survive_a_saved_session() {
    let mut first = document();
    let mut t = track(vec![clip(1, 10, 0, 0, 1000)]);
    t.parked = vec![clip(2, 11, 0, 0, 1000)];
    first.update(&t);
    set_gain(1, 0.5);
    set_gain(2, 0.25);
    let state = first.save(vec![7]).expect("a state");
    drop(first);
    fake(|f| assert!(f.documents == 0 && f.edits.is_empty(), "the document is destroyed with its last user"));

    // Cut since it was saved, as a state from an older undo step is.
    let mut d = document();
    let mut cut = track(vec![clip(1, 10, 0, 0, 400), clip(3, 10, 400, 400, 600)]);
    cut.parked = t.parked.clone();
    assert!(d.restore(&state, &cut));
    assert_eq!((gains(1), gains(2), gains(3)), (vec![0.5], vec![0.25], vec![0.5]));
    assert!(!d.take_changed(), "restoring is no edit");
    drop(d);

    let mut d = document();
    assert!(!d.restore(b"damaged", &t));
    assert_eq!(gains(1), [1.0], "it plays unedited");
    no_violations();
}

#[test]
fn a_clip_moved_to_another_track_takes_its_edits_along() {
    let (mut a, mut b) = (document(), document());
    a.update(&track(vec![clip(1, 10, 0, 0, 1000)]));
    b.update(&track(Vec::new()));
    set_gain(1, 0.5);
    a.update(&track(Vec::new()));
    b.update(&track(vec![clip(2, 10, 0, 3000, 1000)]));
    assert_eq!(gains(2), [0.5]);
    no_violations();
}

#[test]
fn a_view_is_told_the_selected_clips() {
    let mut d = document();
    d.update(&track(vec![clip(1, 10, 0, 0, 1000), clip(2, 10, 1000, 1000, 1000)]));
    let view = bind(&mut d, &[2]);
    d.select(&view, &[2, 99], Some((0.0, 1.0)));
    fake(|f| assert_eq!(f.selected, f.assigned));
    d.select(&view, &[], None);
    fake(|f| assert!(f.selected.is_empty()));
    no_violations();
}

#[test]
fn a_stretched_clip_plays_as_recorded_when_the_plugin_cannot_stretch() {
    let mut d = document();
    let mut c = clip(1, 10, 0, 0, 1000);
    c.stretch = 1.5;
    d.update(&track(vec![c]));
    assert!(d.playing().is_empty());
}

#[test]
fn overlapping_clips_are_on_different_lanes() {
    let clips = [clip(1, 10, 0, 0, 100), clip(2, 10, 0, 90, 100), clip(3, 10, 0, 190, 100), clip(4, 10, 0, 195, 10)];
    assert_eq!(lanes(&clips), [vec![1, 3], vec![2, 4]]);
    assert!(lanes(&[]).is_empty());
}
