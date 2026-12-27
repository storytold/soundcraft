//! Output paths a session setting names for listening, rather than for a track's output: the
//! Audition Path, where previews of files that are not in the session play.
//!
//! Such a setting is text in `EditState::flags` (`key=path name`). It is read on the audio thread,
//! so it is found without allocating, and the path it names is matched as routes match paths:
//! without regard to case.

use super::{Session, Speaker, TrackKind, fitted_channels, main_channels, main_first_channel};
use soundcraft_dsp::db_to_gain;
use soundcraft_model::{ChannelFormat, OutputPath};
use std::ops::Bound;

/// The session setting (text in `EditState::flags`) naming the Audition Path. Absent: the main
/// path.
pub const AUDITION_PATH_KEY: &str = "io.audition_path";

/// The path name the text setting `key` holds, if any. Allocates nothing.
pub fn path_setting<'a>(s: &'a Session, key: &str) -> Option<&'a str> {
    s.edit
        .flags
        .range::<str, _>((Bound::Included(key), Bound::Unbounded))
        .take_while(|flag| flag.starts_with(key))
        .find_map(|flag| flag.get(key.len()..).and_then(|rest| rest.strip_prefix('=')))
}

/// The output path called `name` (any case) and its place in `Session::outputs`; 0 is the main path.
pub fn output_path_named<'a>(s: &'a Session, name: &str) -> Option<(usize, &'a OutputPath)> {
    s.outputs.iter().enumerate().find(|(_, path)| path.name.eq_ignore_ascii_case(name))
}

/// The Audition Path the session names, when that path exists.
pub fn audition_path(s: &Session) -> Option<(usize, &OutputPath)> {
    path_setting(s, AUDITION_PATH_KEY).and_then(|name| output_path_named(s, name))
}

/// The device channels a stereo preview plays on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewTarget {
    /// The device channel the left side goes to.
    pub left: usize,
    /// The device channel the right side goes to. The same as `left` on a one-speaker target, which
    /// takes the average of the two sides.
    pub right: usize,
    /// It plays where the main mix does: the master faders set its base level.
    pub main: bool,
}

impl PreviewTarget {
    /// Left and right on device channels 1 and 2, as the main path on them plays them.
    pub const FRONT: PreviewTarget = PreviewTarget { left: 0, right: 1, main: true };

    /// A preview on a path of `format` that starts on device channel `first`: left and right on
    /// the path's left and right speakers, or their average on its first channel when it has no
    /// such pair (a mono path, Ambisonics).
    fn on(first: usize, format: ChannelFormat, main: bool) -> PreviewTarget {
        let speakers = format.speakers();
        let at = |speaker| speakers.iter().position(|s| *s == speaker);
        match (at(Speaker::L), at(Speaker::R)) {
            (Some(l), Some(r)) => PreviewTarget { left: first + l, right: first + r, main },
            _ => PreviewTarget { left: first, right: first, main },
        }
    }
}

/// Where previews play on a device of `channels` outputs: on the Audition Path when the session
/// names one that fits the device, else where the main mix plays, folded to the first two
/// channels (one on a mono device) as the main mix is when it doesn't fit.
pub fn preview_target(s: &Session, channels: usize) -> PreviewTarget {
    if let Some((index, path)) = audition_path(s)
        && index > 0
        && let Some(range) = fitted_channels(path, channels)
    {
        return PreviewTarget::on(range.start, path.format, false);
    }
    let first = main_first_channel(s, channels);
    if first + main_channels(s) <= channels {
        PreviewTarget::on(first, s.main_format(), true)
    } else if channels <= 1 {
        PreviewTarget { left: 0, right: 0, main: true }
    } else {
        PreviewTarget::FRONT
    }
}

/// The level the master faders give what plays on the main path, as a factor: their static
/// levels one after the other. Inactive ones play no part.
pub fn main_fader_gain(s: &Session) -> f32 {
    s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive).map(|t| db_to_gain(t.mixer.volume_db)).product()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(paths: &[(&str, u16, ChannelFormat)]) -> Session {
        let mut s = Session::default();
        s.outputs.clear();
        for (name, first_channel, format) in paths {
            s.outputs.push(OutputPath { name: (*name).into(), first_channel: *first_channel, format: *format });
        }
        s
    }

    fn name(s: &mut Session, path: &str) {
        s.edit.flags.insert(format!("{AUDITION_PATH_KEY}={path}"));
    }

    #[test]
    fn the_setting_is_found_among_others_and_matched_in_any_case() {
        let mut s = session(&[("Out 1-2", 0, ChannelFormat::Stereo), ("Phones", 2, ChannelFormat::Stereo)]);
        s.edit.flags.insert("io.audition_paths=Out 1-2".into());
        s.edit.flags.insert("io.audition=Out 1-2".into());
        assert_eq!(audition_path(&s), None, "only its own key counts");
        name(&mut s, "PHONES");
        assert_eq!(path_setting(&s, AUDITION_PATH_KEY), Some("PHONES"));
        assert_eq!(audition_path(&s).map(|(i, _)| i), Some(1));
    }

    #[test]
    fn a_preview_plays_where_the_main_mix_does_unless_a_path_is_named() {
        let mut s = session(&[("Main", 2, ChannelFormat::Stereo), ("Phones", 4, ChannelFormat::Stereo)]);
        assert_eq!(preview_target(&s, 8), PreviewTarget { left: 2, right: 3, main: true }, "the main path moved to 3-4");
        assert_eq!(preview_target(&s, 2), PreviewTarget::FRONT, "folded as the main mix is");
        name(&mut s, "phones");
        assert_eq!(preview_target(&s, 8), PreviewTarget { left: 4, right: 5, main: false });
        assert_eq!(preview_target(&s, 4), PreviewTarget { left: 2, right: 3, main: true }, "a path the device lacks: the main");
        s.edit.flags.clear();
        name(&mut s, "Gone");
        assert_eq!(preview_target(&s, 8).left, 2, "a path no longer there: the main");
        s.edit.flags.clear();
        name(&mut s, "main");
        assert!(preview_target(&s, 8).main);
    }

    #[test]
    fn a_path_takes_the_sides_on_its_left_and_right_speakers() {
        let mut s = session(&[("Out 1-2", 0, ChannelFormat::Stereo), ("Mono", 6, ChannelFormat::Mono), ("LCR", 2, ChannelFormat::Lcr)]);
        name(&mut s, "Mono");
        assert_eq!(preview_target(&s, 8), PreviewTarget { left: 6, right: 6, main: false });
        s.edit.flags.clear();
        name(&mut s, "LCR");
        assert_eq!(preview_target(&s, 8), PreviewTarget { left: 2, right: 3, main: false });
        let surround = session(&[("Out 1-6", 0, ChannelFormat::Surround51)]);
        assert_eq!(preview_target(&surround, 8), PreviewTarget { left: 0, right: 1, main: true });
        assert_eq!(preview_target(&surround, 1), PreviewTarget { left: 0, right: 0, main: true }, "a mono device");
    }

    #[test]
    fn the_master_faders_set_the_main_paths_level_one_after_the_other() {
        let mut s = Session::default();
        assert_eq!(main_fader_gain(&s), 1.0, "none: as it is");
        for db in [-6.0, -6.0, -40.0] {
            let t = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(t).unwrap().mixer.volume_db = db;
        }
        let off = s.tracks.last().unwrap().id;
        s.track_mut(off).unwrap().inactive = true;
        let gain = main_fader_gain(&s);
        assert!((gain - db_to_gain(-12.0)).abs() < 1e-4, "{gain}");
    }
}
