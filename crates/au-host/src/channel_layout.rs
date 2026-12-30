//! The channel layout the host gives an Audio Unit bus: an `AudioChannelLayout` named by its
//! tag, for the buses whose channels SoundCraft knows (mono and stereo). Plain data with no
//! calls into the system, so these tests run on every OS; `ffi` sets it on the unit.

/// `kAudioChannelLayoutTag_Mono`: `(100 << 16) | 1`.
pub(crate) const TAG_MONO: u32 = (100 << 16) | 1;
/// `kAudioChannelLayoutTag_Stereo`: `(101 << 16) | 2`.
pub(crate) const TAG_STEREO: u32 = (101 << 16) | 2;

/// `kAudioChannelLayoutTag_UseChannelDescriptions`: the channels are the descriptions.
const TAG_USE_DESCRIPTIONS: u32 = 0;
/// `kAudioChannelLayoutTag_UseChannelBitmap`: the channels are the bitmap's set bits.
const TAG_USE_BITMAP: u32 = 1 << 16;

/// `AudioChannelDescription`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct AudioChannelDescription {
    label: u32,
    flags: u32,
    coordinates: [f32; 3],
}

/// `AudioChannelLayout` with room for one channel description, as the C header declares it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct AudioChannelLayout {
    pub(crate) tag: u32,
    bitmap: u32,
    number_descriptions: u32,
    descriptions: [AudioChannelDescription; 1],
}

/// Bytes of a layout named by its tag: the header without channel descriptions.
pub(crate) const TAG_LAYOUT_SIZE: usize = std::mem::offset_of!(AudioChannelLayout, descriptions);

impl AudioChannelLayout {
    /// A layout named by `tag`, with no channel descriptions.
    pub(crate) fn from_tag(tag: u32) -> AudioChannelLayout {
        AudioChannelLayout { tag, ..AudioChannelLayout::default() }
    }
}

/// A bus's channel layout as the unit reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BusLayout {
    /// The unit has no layout property on the bus (`kAudioUnitErr_InvalidProperty`).
    NotTaken,
    /// The property is there but holds no layout: size 0, `kAudioUnitErr_PropertyNotInUse`,
    /// which is how Apple documents a layout property that is implemented but not set, or
    /// `kAudioUnitErr_InvalidPropertyValue`, which is what units built on Apple's AU base
    /// classes (AUNewPitch, AUSampler, AUMIDISynth) answer when no layout is set.
    Empty,
    /// A layout: its tag and how many channels it describes.
    Layout { tag: u32, channels: u32 },
}

/// `kAudioUnitErr_InvalidProperty`: the unit has no such property on the bus.
pub(crate) const ERR_INVALID_PROPERTY: i32 = -10879;
/// `kAudioUnitErr_PropertyNotInUse`: the bus takes a layout but has none set.
const ERR_PROPERTY_NOT_IN_USE: i32 = -10850;
/// `kAudioUnitErr_InvalidPropertyValue`: the bus takes a layout but has none set, as units on
/// Apple's AU base classes say it, when asked about the property and when it is read.
const ERR_INVALID_PROPERTY_VALUE: i32 = -10851;
/// `kAudio_ParamError`, for a reply too short to be a layout or a size too large for one.
const ERR_PARAM: i32 = -50;
/// The most bytes a reported layout may take: the header and 200 channel descriptions, far more
/// than any bus has channels. A unit that reports more is not read.
const MAX_LAYOUT_SIZE: usize = 4096;

impl BusLayout {
    /// The layout a header (tag, bitmap, number of descriptions) describes. A named tag
    /// carries its channel count in its low 16 bits.
    fn from_header(tag: u32, bitmap: u32, number_descriptions: u32) -> BusLayout {
        let channels = match tag {
            TAG_USE_DESCRIPTIONS => number_descriptions,
            TAG_USE_BITMAP => bitmap.count_ones(),
            _ => tag & 0xFFFF,
        };
        BusLayout::Layout { tag, channels }
    }

    /// A bus's layout from the unit's answers: `info` is the status and size it gave when
    /// asked about the property, and `read` fills a buffer of whole words with it, giving the
    /// status and the bytes it wrote. A read that fails is `Err` with its status, never taken
    /// for a missing layout.
    pub(crate) fn read(info: (i32, u32), read: impl FnOnce(&mut [u32]) -> (i32, u32)) -> Result<BusLayout, i32> {
        let size = match info {
            (ERR_INVALID_PROPERTY, _) => return Ok(BusLayout::NotTaken),
            (0, 0) | (ERR_PROPERTY_NOT_IN_USE | ERR_INVALID_PROPERTY_VALUE, _) => return Ok(BusLayout::Empty),
            // The unit decides this size, so it is bounded before a buffer is allocated for it.
            (0, size) if size as usize > MAX_LAYOUT_SIZE => return Err(ERR_PARAM),
            (0, size) => size as usize,
            (st, _) => return Err(st),
        };
        // Whole words, so the header fields are aligned; a layout is at least its header.
        let mut buf = vec![0u32; size.max(TAG_LAYOUT_SIZE).div_ceil(4)];
        let reply = read(&mut buf);
        match (reply, buf.as_slice()) {
            ((0, 0) | (ERR_PROPERTY_NOT_IN_USE | ERR_INVALID_PROPERTY_VALUE, _), _) => Ok(BusLayout::Empty),
            ((0, got), &[tag, bitmap, descriptions, ..]) if got as usize >= TAG_LAYOUT_SIZE => Ok(BusLayout::from_header(tag, bitmap, descriptions)),
            ((0, _), _) => Err(ERR_PARAM),
            ((st, _), _) => Err(st),
        }
    }
}

/// `kAudioUnitErr_PropertyNotWritable`: the unit's layout is its own and can't be changed.
pub(crate) const ERR_PROPERTY_NOT_WRITABLE: i32 = -10865;
/// `kAudioUnitErr_FormatNotSupported`, for a format the bus's remaining layout doesn't fit.
const ERR_FORMAT_NOT_SUPPORTED: i32 = -10868;

/// How asking the unit to clear a bus's channel layout went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClearOutcome {
    /// The unit cleared it.
    Cleared,
    /// The unit has no layout property on the bus (`kAudioUnitErr_InvalidProperty`).
    NotTaken,
    /// The unit left its layout as it was: read-only (`kAudioUnitErr_PropertyNotWritable`), or
    /// another refusal (some buses refuse to clear a layout they require). The status says which.
    Kept(i32),
}

impl ClearOutcome {
    /// What the unit's answer to a clear (`AudioUnitSetProperty` with no value) means.
    pub(crate) fn from_status(st: i32) -> ClearOutcome {
        match st {
            0 => ClearOutcome::Cleared,
            ERR_INVALID_PROPERTY => ClearOutcome::NotTaken,
            st => ClearOutcome::Kept(st),
        }
    }
}

/// Whether a bus may play a format of `channels` channels once it is set: `cleared` is how the
/// clear before the format went and `set` whether the unit took the layout for `channels` after
/// it. When it did, that layout is in place. Otherwise (refused, or none for that many channels)
/// whatever layout the bus reports now (`read`) must be absent or have `channels` channels: a
/// clear the unit accepted may still leave one (a unit can set its own for the new format), and
/// a read-only one is never cleared. `Err` is a layout that doesn't fit, with the clear's refusal
/// when there was one, or a read that failed, so the format isn't used under a stale layout.
pub(crate) fn settle(channels: usize, cleared: ClearOutcome, set: bool, read: impl FnOnce() -> Result<BusLayout, i32>) -> Result<(), i32> {
    if set {
        return Ok(());
    }
    match read()? {
        BusLayout::NotTaken | BusLayout::Empty => Ok(()),
        BusLayout::Layout { channels: n, .. } if n as usize == channels => Ok(()),
        BusLayout::Layout { .. } => Err(match cleared {
            ClearOutcome::Kept(st) => st,
            ClearOutcome::Cleared | ClearOutcome::NotTaken => ERR_FORMAT_NOT_SUPPORTED,
        }),
    }
}

/// The layout tag for a bus of `channels` channels, when SoundCraft knows what they are: mono
/// and stereo. Wider buses get none, since the strip's speaker arrangement isn't known here.
pub(crate) fn tag_for(channels: usize) -> Option<u32> {
    match channels {
        1 => Some(TAG_MONO),
        2 => Some(TAG_STEREO),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `kAudioUnitErr_CannotDoInCurrentContext`: a read that failed, not an answer about the layout.
    const ERR_CANNOT_DO_NOW: i32 = -10863;

    #[test]
    fn layouts_match_the_c_headers() {
        assert_eq!(std::mem::size_of::<AudioChannelDescription>(), 20);
        assert_eq!(TAG_LAYOUT_SIZE, 12);
        assert_eq!(std::mem::size_of::<AudioChannelLayout>(), 32);
    }

    #[test]
    fn only_mono_and_stereo_buses_get_a_layout() {
        assert_eq!(tag_for(1), Some(0x0064_0001), "kAudioChannelLayoutTag_Mono");
        assert_eq!(tag_for(2), Some(0x0065_0002), "kAudioChannelLayoutTag_Stereo");
        assert_eq!(tag_for(0), None);
        assert_eq!(tag_for(6), None, "the strip's speaker arrangement isn't known here");
        assert_eq!(AudioChannelLayout::from_tag(TAG_STEREO).number_descriptions, 0);
    }

    #[test]
    fn a_layout_counts_its_channels_however_it_names_them() {
        let channels = |tag, bitmap, n| match BusLayout::from_header(tag, bitmap, n) {
            BusLayout::Layout { channels, .. } => channels,
            other => panic!("{other:?} is not a layout"),
        };
        assert_eq!(channels(TAG_STEREO, 0, 0), 2);
        assert_eq!(channels(TAG_USE_DESCRIPTIONS, 0, 4), 4, "by its descriptions");
        assert_eq!(channels(TAG_USE_BITMAP, 0b1011, 0), 3, "by its bitmap");
    }

    /// A wider format is accepted only once the layout left on the bus fits it: a read-only
    /// stereo layout, or a stereo one the unit still reports after a clear it accepted, refuses
    /// four channels; an absent or fitting layout, or one of ours just set, is fine.
    #[test]
    fn a_format_is_kept_only_under_a_layout_that_fits_it() {
        let stereo = || Ok(BusLayout::Layout { tag: TAG_STEREO, channels: 2 });
        let read_only = ClearOutcome::from_status(ERR_PROPERTY_NOT_WRITABLE);
        assert_eq!(read_only, ClearOutcome::Kept(ERR_PROPERTY_NOT_WRITABLE), "a read-only layout is not cleared");
        assert_eq!(ClearOutcome::from_status(ERR_INVALID_PROPERTY), ClearOutcome::NotTaken);
        assert_eq!(settle(4, read_only, false, stereo), Err(ERR_PROPERTY_NOT_WRITABLE), "the read-only stereo layout stays");
        assert!(settle(4, ClearOutcome::Cleared, false, stereo).is_err(), "a clear that left stereo in place");
        assert_eq!(settle(4, ClearOutcome::Cleared, false, || Ok(BusLayout::Empty)), Ok(()));
        assert_eq!(settle(4, ClearOutcome::NotTaken, false, || Ok(BusLayout::NotTaken)), Ok(()));
        assert_eq!(settle(4, read_only, false, || Ok(BusLayout::Layout { tag: TAG_USE_DESCRIPTIONS, channels: 4 })), Ok(()));
        assert_eq!(settle(2, read_only, false, stereo), Ok(()), "a read-only layout that fits");
        assert_eq!(
            settle(4, ClearOutcome::Cleared, false, || Err(ERR_CANNOT_DO_NOW)),
            Err(ERR_CANNOT_DO_NOW),
            "a failed read is not an absent layout"
        );
        let unread = || -> Result<BusLayout, i32> { panic!("our layout was just set") };
        assert_eq!(settle(2, read_only, true, unread), Ok(()));
    }

    #[test]
    fn a_failed_read_is_never_a_missing_layout() {
        let unread = |_: &mut [u32]| -> (i32, u32) { panic!("nothing to read") };
        assert_eq!(BusLayout::read((ERR_INVALID_PROPERTY, 0), unread), Ok(BusLayout::NotTaken));
        assert_eq!(BusLayout::read((0, 0), unread), Ok(BusLayout::Empty));
        // Implemented but not set, whether asking about it or reading it says so.
        assert_eq!(BusLayout::read((ERR_PROPERTY_NOT_IN_USE, 0), unread), Ok(BusLayout::Empty));
        assert_eq!(BusLayout::read((0, 12), |_| (ERR_PROPERTY_NOT_IN_USE, 0)), Ok(BusLayout::Empty));
        assert_eq!(BusLayout::read((ERR_CANNOT_DO_NOW, 0), unread), Err(ERR_CANNOT_DO_NOW), "asking about it failed");
        // Stereo by two channel descriptions: 52 bytes, more than a tag layout.
        let described = |buf: &mut [u32]| {
            assert!(buf.len() * 4 >= 52, "room for the whole layout");
            buf[2] = 2;
            (0, 52)
        };
        assert_eq!(BusLayout::read((0, 52), described), Ok(BusLayout::Layout { tag: TAG_USE_DESCRIPTIONS, channels: 2 }));
        assert_eq!(BusLayout::read((0, 52), |_| (ERR_CANNOT_DO_NOW, 0)), Err(ERR_CANNOT_DO_NOW), "reading it failed");
        assert!(BusLayout::read((0, 52), |_| (0, 4)).is_err(), "shorter than a layout's header");
        // The size is the unit's to report: one past the bound is refused without a buffer.
        assert_eq!(BusLayout::read((0, MAX_LAYOUT_SIZE as u32 + 1), unread), Err(ERR_PARAM), "too large to be a layout");
        assert_eq!(BusLayout::read((0, u32::MAX), unread), Err(ERR_PARAM));
        let at_bound = |buf: &mut [u32]| {
            assert_eq!(buf.len() * 4, MAX_LAYOUT_SIZE);
            (0, MAX_LAYOUT_SIZE as u32)
        };
        assert!(BusLayout::read((0, MAX_LAYOUT_SIZE as u32), at_bound).is_ok(), "the bound itself is read");
    }

    /// A unit with no layout on a bus says so in one of several ways, and each is no layout:
    /// a wider track then gets as many channels as it has, as before layouts were set. AUNewPitch
    /// answers `kAudioUnitErr_InvalidPropertyValue` until a layout is set; the matrix reverb's
    /// input bus has no layout property (`kAudioUnitErr_InvalidProperty`). Other failures stay
    /// failures, so a format is never used under a layout that couldn't be read.
    #[test]
    fn no_layout_set_is_not_a_failed_read() {
        let unread = |_: &mut [u32]| -> (i32, u32) { panic!("nothing to read") };
        assert_eq!(BusLayout::read((ERR_INVALID_PROPERTY_VALUE, 0), unread), Ok(BusLayout::Empty), "none set, asking about it");
        assert_eq!(BusLayout::read((0, 12), |_| (ERR_INVALID_PROPERTY_VALUE, 0)), Ok(BusLayout::Empty), "none set, reading it");
        assert_eq!(BusLayout::read((ERR_INVALID_PROPERTY, 0), unread), Ok(BusLayout::NotTaken), "no layout property on the bus");
        assert_eq!(BusLayout::read((ERR_CANNOT_DO_NOW, 0), unread), Err(ERR_CANNOT_DO_NOW));
        assert_eq!(BusLayout::read((0, 12), |_| (ERR_CANNOT_DO_NOW, 0)), Err(ERR_CANNOT_DO_NOW));
        // Six channels, where SoundCraft sets no layout: the unit's "none set" lets them through.
        let none_set = || BusLayout::read((ERR_INVALID_PROPERTY_VALUE, 0), unread);
        assert_eq!(settle(6, ClearOutcome::Cleared, false, none_set), Ok(()));
        let no_property = || BusLayout::read((ERR_INVALID_PROPERTY, 0), unread);
        assert_eq!(settle(6, ClearOutcome::NotTaken, false, no_property), Ok(()));
    }
}
