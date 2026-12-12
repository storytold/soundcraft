//! The channel layout the host gives an Audio Unit bus: an `AudioChannelLayout` named by its
//! tag, for the buses whose channels SoundCraft knows (mono and stereo). Plain data with no
//! calls into the system, so these tests run on every OS; `ffi` sets it on the unit.

/// `kAudioChannelLayoutTag_Mono`: `(100 << 16) | 1`.
pub(crate) const TAG_MONO: u32 = (100 << 16) | 1;
/// `kAudioChannelLayoutTag_Stereo`: `(101 << 16) | 2`.
pub(crate) const TAG_STEREO: u32 = (101 << 16) | 2;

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
}
