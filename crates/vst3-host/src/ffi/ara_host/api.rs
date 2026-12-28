//! The ARA 2 C interface (`ARAInterface.h`), as far as this host uses it: names, order and layout as in Celemony's
//! header, which is Apache-2.0 (see `ATTRIBUTION.md`). On x86 the structs are packed; elsewhere they have C layout.

#![allow(non_snake_case, clippy::pub_underscore_fields)]

use std::ffi::{c_char, c_void};

pub type Ref = *mut c_void;
pub type Str = *const c_char;
pub type Bool = i32;
pub const TRUE: Bool = 1;
pub const FALSE: Bool = 0;

pub const API_2_0_FINAL: i32 = 4;
pub const API_2_3_FINAL: i32 = 6;

pub const ROLE_PLAYBACK_RENDERER: i32 = 1;
pub const ROLE_EDITOR_RENDERER: i32 = 1 << 1;
pub const ROLE_EDITOR_VIEW: i32 = 1 << 2;
pub const ALL_ROLES: i32 = ROLE_PLAYBACK_RENDERER | ROLE_EDITOR_RENDERER | ROLE_EDITOR_VIEW;

pub const TRANSFORM_TIMESTRETCH: i32 = 1;

pub const CONTENT_NOTES: i32 = 10;
pub const CONTENT_TEMPO: i32 = 20;
pub const CONTENT_BAR_SIGNATURES: i32 = 21;
pub const GRADE_INITIAL: i32 = 0;
pub const GRADE_ADJUSTED: i32 = 2;

pub const ANALYSIS_STARTED: i32 = 0;
pub const ANALYSIS_COMPLETED: i32 = 2;

macro_rules! ara_structs {
    ($($(#[$m:meta])* pub struct $name:ident { $(pub $f:ident: $t:ty,)* })*) => {$(
        $(#[$m])*
        #[cfg_attr(any(target_arch = "x86_64", target_arch = "x86"), repr(C, packed))]
        #[cfg_attr(not(any(target_arch = "x86_64", target_arch = "x86")), repr(C))]
        #[derive(Clone, Copy)]
        pub struct $name { $(pub $f: $t,)* }
    )*};
}

type F<T> = Option<T>;

ara_structs! {
    pub struct Color { pub r: f32, pub g: f32, pub b: f32, }
    pub struct DocumentProperties { pub structSize: usize, pub name: Str, }
    pub struct MusicalContextProperties { pub structSize: usize, pub name: Str, pub orderIndex: i32, pub color: *const Color, }
    pub struct RegionSequenceProperties {
        pub structSize: usize, pub name: Str, pub orderIndex: i32, pub musicalContextRef: Ref, pub color: *const Color,
    }
    pub struct AudioSourceProperties {
        pub structSize: usize, pub name: Str, pub persistentID: Str, pub sampleCount: i64, pub sampleRate: f64,
        pub channelCount: i32, pub merits64BitSamples: Bool, pub channelArrangementDataType: i32, pub channelArrangement: *const c_void,
    }
    pub struct AudioModificationProperties { pub structSize: usize, pub name: Str, pub persistentID: Str, }
    pub struct PlaybackRegionProperties {
        pub structSize: usize, pub transformationFlags: i32,
        pub startInModificationTime: f64, pub durationInModificationTime: f64,
        pub startInPlaybackTime: f64, pub durationInPlaybackTime: f64,
        pub musicalContextRef: Ref, pub regionSequenceRef: Ref, pub name: Str, pub color: *const Color,
    }
    pub struct ContentTimeRange { pub start: f64, pub duration: f64, }
    pub struct ContentTempoEntry { pub timePosition: f64, pub quarterPosition: f64, }
    pub struct ContentNote {
        pub frequency: f32, pub pitchNumber: i32, pub volume: f32,
        pub startPosition: f64, pub attackDuration: f64, pub noteDuration: f64, pub signalDuration: f64,
    }
    pub struct ContentBarSignature { pub numerator: i32, pub denominator: i32, pub position: f64, }

    pub struct AudioAccessControllerInterface {
        pub structSize: usize,
        pub createAudioReaderForSource: F<unsafe extern "C" fn(Ref, Ref, Bool) -> Ref>,
        pub readAudioSamples: F<unsafe extern "C" fn(Ref, Ref, i64, i64, *const *mut c_void) -> Bool>,
        pub destroyAudioReader: F<unsafe extern "C" fn(Ref, Ref)>,
    }
    pub struct ArchivingControllerInterface {
        pub structSize: usize,
        pub getArchiveSize: F<unsafe extern "C" fn(Ref, Ref) -> usize>,
        pub readBytesFromArchive: F<unsafe extern "C" fn(Ref, Ref, usize, usize, *mut u8) -> Bool>,
        pub writeBytesToArchive: F<unsafe extern "C" fn(Ref, Ref, usize, usize, *const u8) -> Bool>,
        pub notifyDocumentArchivingProgress: F<unsafe extern "C" fn(Ref, f32)>,
        pub notifyDocumentUnarchivingProgress: F<unsafe extern "C" fn(Ref, f32)>,
        pub getDocumentArchiveID: F<unsafe extern "C" fn(Ref, Ref) -> Str>,
    }
    pub struct ContentAccessControllerInterface {
        pub structSize: usize,
        pub isMusicalContextContentAvailable: F<unsafe extern "C" fn(Ref, Ref, i32) -> Bool>,
        pub getMusicalContextContentGrade: F<unsafe extern "C" fn(Ref, Ref, i32) -> i32>,
        pub createMusicalContextContentReader: F<unsafe extern "C" fn(Ref, Ref, i32, *const ContentTimeRange) -> Ref>,
        pub isAudioSourceContentAvailable: F<unsafe extern "C" fn(Ref, Ref, i32) -> Bool>,
        pub getAudioSourceContentGrade: F<unsafe extern "C" fn(Ref, Ref, i32) -> i32>,
        pub createAudioSourceContentReader: F<unsafe extern "C" fn(Ref, Ref, i32, *const ContentTimeRange) -> Ref>,
        pub getContentReaderEventCount: F<unsafe extern "C" fn(Ref, Ref) -> i32>,
        pub getContentReaderDataForEvent: F<unsafe extern "C" fn(Ref, Ref, i32) -> *const c_void>,
        pub destroyContentReader: F<unsafe extern "C" fn(Ref, Ref)>,
    }
    pub struct ModelUpdateControllerInterface {
        pub structSize: usize,
        pub notifyAudioSourceAnalysisProgress: F<unsafe extern "C" fn(Ref, Ref, i32, f32)>,
        pub notifyAudioSourceContentChanged: F<unsafe extern "C" fn(Ref, Ref, *const ContentTimeRange, i32)>,
        pub notifyAudioModificationContentChanged: F<unsafe extern "C" fn(Ref, Ref, *const ContentTimeRange, i32)>,
        pub notifyPlaybackRegionContentChanged: F<unsafe extern "C" fn(Ref, Ref, *const ContentTimeRange, i32)>,
        pub notifyDocumentDataChanged: F<unsafe extern "C" fn(Ref)>,
    }
    pub struct PlaybackControllerInterface {
        pub structSize: usize,
        pub requestStartPlayback: F<unsafe extern "C" fn(Ref)>,
        pub requestStopPlayback: F<unsafe extern "C" fn(Ref)>,
        pub requestSetPlaybackPosition: F<unsafe extern "C" fn(Ref, f64)>,
        pub requestSetCycleRange: F<unsafe extern "C" fn(Ref, f64, f64)>,
        pub requestEnableCycle: F<unsafe extern "C" fn(Ref, Bool)>,
    }
    pub struct DocumentControllerHostInstance {
        pub structSize: usize,
        pub audioAccessControllerHostRef: Ref, pub audioAccessControllerInterface: *const AudioAccessControllerInterface,
        pub archivingControllerHostRef: Ref, pub archivingControllerInterface: *const ArchivingControllerInterface,
        pub contentAccessControllerHostRef: Ref, pub contentAccessControllerInterface: *const ContentAccessControllerInterface,
        pub modelUpdateControllerHostRef: Ref, pub modelUpdateControllerInterface: *const ModelUpdateControllerInterface,
        pub playbackControllerHostRef: Ref, pub playbackControllerInterface: *const PlaybackControllerInterface,
    }
    pub struct RestoreObjectsFilter {
        pub structSize: usize, pub documentData: Bool,
        pub audioSourceIDsCount: usize, pub audioSourceArchiveIDs: *const Str, pub audioSourceCurrentIDs: *const Str,
        pub audioModificationIDsCount: usize, pub audioModificationArchiveIDs: *const Str, pub audioModificationCurrentIDs: *const Str,
    }
    pub struct StoreObjectsFilter {
        pub structSize: usize, pub documentData: Bool,
        pub audioSourceRefsCount: usize, pub audioSourceRefs: *const Ref,
        pub audioModificationRefsCount: usize, pub audioModificationRefs: *const Ref,
    }
    /// The members this host does not call keep their place as plain pointers.
    pub struct DocumentControllerInterface {
        pub structSize: usize,
        pub destroyDocumentController: F<unsafe extern "C" fn(Ref)>,
        pub getFactory: F<unsafe extern "C" fn(Ref) -> *const Factory>,
        pub beginEditing: F<unsafe extern "C" fn(Ref)>,
        pub endEditing: F<unsafe extern "C" fn(Ref)>,
        pub notifyModelUpdates: F<unsafe extern "C" fn(Ref)>,
        pub _deprecatedArchiving: [*const c_void; 3],
        pub updateDocumentProperties: F<unsafe extern "C" fn(Ref, *const DocumentProperties)>,
        pub createMusicalContext: F<unsafe extern "C" fn(Ref, Ref, *const MusicalContextProperties) -> Ref>,
        pub updateMusicalContextProperties: F<unsafe extern "C" fn(Ref, Ref, *const MusicalContextProperties)>,
        pub updateMusicalContextContent: F<unsafe extern "C" fn(Ref, Ref, *const ContentTimeRange, i32)>,
        pub destroyMusicalContext: F<unsafe extern "C" fn(Ref, Ref)>,
        pub createAudioSource: F<unsafe extern "C" fn(Ref, Ref, *const AudioSourceProperties) -> Ref>,
        pub updateAudioSourceProperties: F<unsafe extern "C" fn(Ref, Ref, *const AudioSourceProperties)>,
        pub updateAudioSourceContent: F<unsafe extern "C" fn(Ref, Ref, *const ContentTimeRange, i32)>,
        pub enableAudioSourceSamplesAccess: F<unsafe extern "C" fn(Ref, Ref, Bool)>,
        pub deactivateAudioSourceForUndoHistory: F<unsafe extern "C" fn(Ref, Ref, Bool)>,
        pub destroyAudioSource: F<unsafe extern "C" fn(Ref, Ref)>,
        pub createAudioModification: F<unsafe extern "C" fn(Ref, Ref, Ref, *const AudioModificationProperties) -> Ref>,
        pub cloneAudioModification: F<unsafe extern "C" fn(Ref, Ref, Ref, *const AudioModificationProperties) -> Ref>,
        pub updateAudioModificationProperties: F<unsafe extern "C" fn(Ref, Ref, *const AudioModificationProperties)>,
        pub deactivateAudioModificationForUndoHistory: F<unsafe extern "C" fn(Ref, Ref, Bool)>,
        pub destroyAudioModification: F<unsafe extern "C" fn(Ref, Ref)>,
        pub createPlaybackRegion: F<unsafe extern "C" fn(Ref, Ref, Ref, *const PlaybackRegionProperties) -> Ref>,
        pub updatePlaybackRegionProperties: F<unsafe extern "C" fn(Ref, Ref, *const PlaybackRegionProperties)>,
        pub destroyPlaybackRegion: F<unsafe extern "C" fn(Ref, Ref)>,
        pub isAudioSourceContentAvailable: F<unsafe extern "C" fn(Ref, Ref, i32) -> Bool>,
        pub isAudioSourceContentAnalysisIncomplete: F<unsafe extern "C" fn(Ref, Ref, i32) -> Bool>,
        pub requestAudioSourceContentAnalysis: F<unsafe extern "C" fn(Ref, Ref, usize, *const i32)>,
        pub _sourceAndModificationReaders: [*const c_void; 5],
        pub isPlaybackRegionContentAvailable: F<unsafe extern "C" fn(Ref, Ref, i32) -> Bool>,
        pub _getPlaybackRegionContentGrade: *const c_void,
        pub createPlaybackRegionContentReader: F<unsafe extern "C" fn(Ref, Ref, i32, *const ContentTimeRange) -> Ref>,
        pub getContentReaderEventCount: F<unsafe extern "C" fn(Ref, Ref) -> i32>,
        pub getContentReaderDataForEvent: F<unsafe extern "C" fn(Ref, Ref, i32) -> *const c_void>,
        pub destroyContentReader: F<unsafe extern "C" fn(Ref, Ref)>,
        pub createRegionSequence: F<unsafe extern "C" fn(Ref, Ref, *const RegionSequenceProperties) -> Ref>,
        pub updateRegionSequenceProperties: F<unsafe extern "C" fn(Ref, Ref, *const RegionSequenceProperties)>,
        pub destroyRegionSequence: F<unsafe extern "C" fn(Ref, Ref)>,
        pub getPlaybackRegionHeadAndTailTime: F<unsafe extern "C" fn(Ref, Ref, *mut f64, *mut f64)>,
        pub restoreObjectsFromArchive: F<unsafe extern "C" fn(Ref, Ref, *const RestoreObjectsFilter) -> Bool>,
        pub storeObjectsToArchive: F<unsafe extern "C" fn(Ref, Ref, *const StoreObjectsFilter) -> Bool>,
        pub _later: [*const c_void; 7],
    }
    pub struct DocumentControllerInstance {
        pub structSize: usize, pub documentControllerRef: Ref, pub documentControllerInterface: *const DocumentControllerInterface,
    }
    pub struct InterfaceConfiguration {
        pub structSize: usize, pub desiredApiGeneration: i32, pub assertFunctionAddress: *const AssertFunction,
    }
    pub struct Factory {
        pub structSize: usize,
        pub lowestSupportedApiGeneration: i32,
        pub highestSupportedApiGeneration: i32,
        pub factoryID: Str,
        pub initializeARAWithConfiguration: F<unsafe extern "C" fn(*const InterfaceConfiguration)>,
        pub uninitializeARA: F<unsafe extern "C" fn()>,
        pub plugInName: Str, pub manufacturerName: Str, pub informationURL: Str, pub version: Str,
        pub createDocumentControllerWithDocument:
            F<unsafe extern "C" fn(*const DocumentControllerHostInstance, *const DocumentProperties) -> *const DocumentControllerInstance>,
        pub documentArchiveID: Str,
        pub compatibleDocumentArchiveIDsCount: usize, pub compatibleDocumentArchiveIDs: *const Str,
        pub analyzeableContentTypesCount: usize, pub analyzeableContentTypes: *const i32,
        pub supportedPlaybackTransformationFlags: i32,
        pub supportsStoringAudioFileChunks: Bool,
    }
    pub struct PlaybackRendererInterface {
        pub structSize: usize,
        pub addPlaybackRegion: F<unsafe extern "C" fn(Ref, Ref)>,
        pub removePlaybackRegion: F<unsafe extern "C" fn(Ref, Ref)>,
    }
    pub struct EditorRendererInterface {
        pub structSize: usize,
        pub addPlaybackRegion: F<unsafe extern "C" fn(Ref, Ref)>,
        pub removePlaybackRegion: F<unsafe extern "C" fn(Ref, Ref)>,
        pub addRegionSequence: F<unsafe extern "C" fn(Ref, Ref)>,
        pub removeRegionSequence: F<unsafe extern "C" fn(Ref, Ref)>,
    }
    pub struct ViewSelection {
        pub structSize: usize,
        pub playbackRegionRefsCount: usize, pub playbackRegionRefs: *const Ref,
        pub regionSequenceRefsCount: usize, pub regionSequenceRefs: *const Ref,
        pub timeRange: *const ContentTimeRange,
    }
    pub struct EditorViewInterface {
        pub structSize: usize,
        pub notifySelection: F<unsafe extern "C" fn(Ref, *const ViewSelection)>,
        pub notifyHideRegionSequences: F<unsafe extern "C" fn(Ref, usize, *const Ref)>,
    }
    pub struct PlugInExtensionInstance {
        pub structSize: usize,
        pub _deprecatedRef: Ref, pub _deprecatedInterface: *const c_void,
        pub playbackRendererRef: Ref, pub playbackRendererInterface: *const PlaybackRendererInterface,
        pub editorRendererRef: Ref, pub editorRendererInterface: *const EditorRendererInterface,
        pub editorViewRef: Ref, pub editorViewInterface: *const EditorViewInterface,
    }
}

pub type AssertFunction = unsafe extern "C" fn(i32, *const c_void, Str);

/// The part of a struct a plugin of the oldest generation we speak fills in.
pub fn has_field<S, T>(size: usize, field: impl Fn(*const S) -> *const T) -> bool {
    let base = std::mem::MaybeUninit::<S>::uninit();
    let at = field(base.as_ptr()) as usize - base.as_ptr() as usize;
    size >= at + size_of::<T>()
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::{
        ArchivingControllerInterface, AudioAccessControllerInterface, AudioModificationProperties, AudioSourceProperties,
        ContentAccessControllerInterface, ContentBarSignature, ContentNote, DocumentControllerHostInstance, DocumentControllerInterface,
        DocumentProperties, EditorRendererInterface, EditorViewInterface, Factory, InterfaceConfiguration, ModelUpdateControllerInterface,
        MusicalContextProperties, PlaybackControllerInterface, PlaybackRegionProperties, PlugInExtensionInstance, RegionSequenceProperties,
        RestoreObjectsFilter, StoreObjectsFilter, ViewSelection,
    };

    /// The sizes and offsets a C compiler gives for `ARAInterface.h` (release 2.3.0) on x86-64.
    #[test]
    fn the_structs_have_the_layout_of_the_c_header() {
        assert_eq!(size_of::<DocumentProperties>(), 16);
        assert_eq!(size_of::<MusicalContextProperties>(), 28);
        assert_eq!(size_of::<RegionSequenceProperties>(), 36);
        assert_eq!(size_of::<AudioSourceProperties>(), 60);
        assert_eq!(size_of::<AudioModificationProperties>(), 24);
        assert_eq!(size_of::<PlaybackRegionProperties>(), 76);
        assert_eq!(size_of::<ContentBarSignature>(), 16);
        assert_eq!(size_of::<ContentNote>(), 44);
        assert_eq!(std::mem::offset_of!(DocumentControllerInterface, isPlaybackRegionContentAvailable), 288);
        assert_eq!(size_of::<AudioAccessControllerInterface>(), 32);
        assert_eq!(size_of::<ArchivingControllerInterface>(), 56);
        assert_eq!(size_of::<ContentAccessControllerInterface>(), 80);
        assert_eq!(size_of::<ModelUpdateControllerInterface>(), 48);
        assert_eq!(size_of::<PlaybackControllerInterface>(), 48);
        assert_eq!(size_of::<DocumentControllerHostInstance>(), 88);
        assert_eq!(size_of::<RestoreObjectsFilter>(), 60);
        assert_eq!(size_of::<StoreObjectsFilter>(), 44);
        assert_eq!(size_of::<DocumentControllerInterface>(), 440);
        assert_eq!(size_of::<InterfaceConfiguration>(), 20);
        assert_eq!(size_of::<Factory>(), 128);
        assert_eq!(size_of::<EditorRendererInterface>(), 40);
        assert_eq!(size_of::<ViewSelection>(), 48);
        assert_eq!(size_of::<EditorViewInterface>(), 24);
        assert_eq!(size_of::<PlugInExtensionInstance>(), 72);
        assert_eq!(std::mem::offset_of!(Factory, documentArchiveID), 80);
        assert_eq!(std::mem::offset_of!(DocumentControllerInterface, storeObjectsToArchive), 376);
    }
}
