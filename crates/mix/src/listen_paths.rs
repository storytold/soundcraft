//! Output paths a session setting names for listening, rather than for a track's output: the
//! Audition Path, where previews of files that are not in the session play.
//!
//! Such a setting is text in `EditState::flags` (`key=path name`). It is read on the audio thread,
//! so it is found without allocating, and the path it names is matched as routes match paths:
//! without regard to case.

use super::automation::{Level, volume_level};
use super::pan::{PanSpec, build_matrix};
use super::{MAX_CHANNELS, PanLaw, Samples, Session, Speaker, TrackKind, fitted_channels, main_channels, main_first_channel};
use soundcraft_dsp::db_to_gain;
use soundcraft_model::{ChannelFormat, OutputPath};
use std::ops::Bound;

/// The session setting (text in `EditState::flags`) naming the Audition Path. Absent: the main
/// path.
pub const AUDITION_PATH_KEY: &str = "io.audition_path";

/// The Audition Path setting that sends previews nowhere: No Output. `setup.io` refuses the
/// built-in route words as path names; a path of that name in a session file is never what the
/// setting names.
pub const AUDITION_NONE: &str = "none";

/// Whether `name` says No Output, as track routing words it: "none" or "no output", in any case,
/// with any space around it.
pub fn names_no_output(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case(AUDITION_NONE) || name.eq_ignore_ascii_case("no output")
}

/// Whether the Audition Path is No Output: previews are not heard.
pub fn audition_off(s: &Session) -> bool {
    path_setting(s, AUDITION_PATH_KEY).is_some_and(names_no_output)
}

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

/// Whether previews can play on `path` on a device of `channels` outputs: the rule playback places
/// output paths by.
pub fn path_fits(path: &OutputPath, channels: usize) -> bool {
    fitted_channels(path, channels).is_some()
}

/// The Audition Path the session names, when that path exists. No Output names none.
pub fn audition_path(s: &Session) -> Option<(usize, &OutputPath)> {
    if audition_off(s) {
        return None;
    }
    // An empty value, as a session file may hold, names no path, also one without a name.
    path_setting(s, AUDITION_PATH_KEY).filter(|name| !name.trim().is_empty()).and_then(|name| output_path_named(s, name))
}

/// Where a stereo preview plays: from device channel `first` on, each of `width` channels takes
/// the gains in `gains` from the preview's left and right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewTarget {
    /// The device channel the path starts on.
    pub first: usize,
    /// How many of `gains` are in use.
    pub width: usize,
    /// For each channel of the path, the gain from the left and from the right.
    pub gains: [[f32; 2]; MAX_CHANNELS],
    /// It plays where the main mix does: the master faders set its base level.
    pub main: bool,
}

impl PreviewTarget {
    /// Left and right on device channels 1 and 2, as the main path on them plays them.
    pub const FRONT: PreviewTarget = PreviewTarget::pair(0, 0, 1, true);

    /// Nowhere: the Audition Path is No Output.
    pub const SILENT: PreviewTarget = PreviewTarget { first: 0, width: 0, gains: [[0.0; 2]; MAX_CHANNELS], main: false };

    /// Left on device channel `first + left` and right on `first + right`; one channel takes
    /// their average when the two are the same.
    pub const fn pair(first: usize, left: usize, right: usize, main: bool) -> PreviewTarget {
        // Speakers past the widest path can't be: rather than trust them, both sides on the first.
        let (left, right) = if left < MAX_CHANNELS && right < MAX_CHANNELS { (left, right) } else { (0, 0) };
        let mut gains = [[0.0; 2]; MAX_CHANNELS];
        if left == right {
            gains[left] = [0.5, 0.5];
        } else {
            gains[left] = [1.0, 0.0];
            gains[right] = [0.0, 1.0];
        }
        let width = if left > right { left + 1 } else { right + 1 };
        PreviewTarget { first, width, gains, main }
    }

    /// A preview on a path of `format` that starts on device channel `first`: left and right on
    /// the path's left and right speakers; on an Ambisonics path, encoded as a stereo track with
    /// its pan at the sides is; else their average on its first channel (a mono path).
    fn on(first: usize, format: ChannelFormat, main: bool) -> PreviewTarget {
        let width = format.channels().min(MAX_CHANNELS);
        if format.is_ambisonic() {
            let spec = PanSpec { stereo: [-1.0, 1.0], surround: None };
            let m = build_matrix(ChannelFormat::Stereo, 2, format, width, &spec, PanLaw::Zero);
            let mut gains = [[0.0; 2]; MAX_CHANNELS];
            for (c, g) in gains.iter_mut().enumerate().take(width) {
                *g = [m[0][c], m[1][c]];
            }
            return PreviewTarget { first, width, gains, main };
        }
        let speakers = format.speakers();
        let at = |speaker| speakers.iter().position(|s| *s == speaker);
        match (at(Speaker::L), at(Speaker::R)) {
            (Some(l), Some(r)) => PreviewTarget::pair(first, l, r, main),
            _ => PreviewTarget::pair(first, 0, 0, main),
        }
    }

    /// The device channels it plays on, with their gains from the left and the right.
    pub fn channels(&self) -> impl Iterator<Item = (usize, [f32; 2])> + '_ {
        self.gains.iter().take(self.width).enumerate().filter(|(_, g)| **g != [0.0; 2]).map(|(c, g)| (self.first + c, *g))
    }
}

/// Where previews play on a device of `channels` outputs: nowhere with No Output, on the Audition
/// Path when the session names one that fits the device, else where the main mix plays, folded to the first two
/// channels (one on a mono device) as the main mix is when it doesn't fit.
pub fn preview_target(s: &Session, channels: usize) -> PreviewTarget {
    if audition_off(s) {
        return PreviewTarget::SILENT;
    }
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
        PreviewTarget::pair(0, 0, 0, true)
    } else {
        PreviewTarget::FRONT
    }
}

/// The level the master faders give what plays on the main path at session sample `at`, as a
/// factor: their levels one after the other, with volume automation read where the main mix
/// reads it. Inactive ones play no part. Previews play while the transport stands, where the mix
/// reads a lane at the stopped position itself, without the delay compensation it reads with
/// while playing.
pub fn main_fader_gain(s: &Session, at: Samples) -> f32 {
    s.tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Master && !t.inactive)
        .map(|t| {
            let db = match volume_level(t) {
                Level::Lane(lane, set) => lane.value_at(at, set),
                Level::Fixed(db) | Level::Ramp { end: db, .. } => db,
            };
            db_to_gain(db)
        })
        .product()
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

    /// Where `t` plays: each device channel with its gains from the left and the right.
    fn placed(t: PreviewTarget) -> Vec<(usize, [f32; 2])> {
        t.channels().collect()
    }

    const L: [f32; 2] = [1.0, 0.0];
    const R: [f32; 2] = [0.0, 1.0];
    const BOTH: [f32; 2] = [0.5, 0.5];

    #[test]
    fn a_preview_plays_where_the_main_mix_does_unless_a_path_is_named() {
        let mut s = session(&[("Main", 2, ChannelFormat::Stereo), ("Phones", 4, ChannelFormat::Stereo)]);
        assert_eq!(placed(preview_target(&s, 8)), [(2, L), (3, R)], "the main path moved to 3-4");
        assert!(preview_target(&s, 8).main);
        assert_eq!(preview_target(&s, 2), PreviewTarget::FRONT, "folded as the main mix is");
        name(&mut s, "phones");
        assert_eq!(placed(preview_target(&s, 8)), [(4, L), (5, R)]);
        assert!(!preview_target(&s, 8).main);
        assert_eq!(placed(preview_target(&s, 4)), [(2, L), (3, R)], "a path the device lacks: the main");
        s.edit.flags.clear();
        name(&mut s, "Gone");
        assert_eq!(placed(preview_target(&s, 8)), [(2, L), (3, R)], "a path no longer there: the main");
        s.edit.flags.clear();
        name(&mut s, "main");
        assert!(preview_target(&s, 8).main);
    }

    /// Settings a session file may hold that no command writes: an empty name, a name with '=' in
    /// it, two settings at once, a path far past any device, paths and a main wider than the
    /// widest strip. None of them panics, every gain is a number, and every channel is one the
    /// device has (or channel 1 when it reports none).
    #[test]
    fn odd_settings_from_a_session_file_play_somewhere_the_device_has() {
        let odd = [
            ("Out 1-2", 0, ChannelFormat::Stereo),
            ("a=b", 2, ChannelFormat::Stereo),
            ("Far", u16::MAX, ChannelFormat::Stereo),
            ("Huge", 0, ChannelFormat::Ambisonics(7)),
            ("", 4, ChannelFormat::Mono),
        ];
        let flags: [&[&str]; 6] = [&[""], &["a=b"], &["Far"], &["Huge"], &["Gone", "a=b"], &["a=b", "Far"]];
        let mains = [(ChannelFormat::Stereo, 0), (ChannelFormat::Ambisonics(7), 0), (ChannelFormat::Atmos916, 0), (ChannelFormat::Stereo, u16::MAX)];
        for (main, main_first) in mains {
            for names in flags {
                let mut s = session(&odd);
                s.outputs[0].format = main;
                s.outputs[0].first_channel = main_first;
                for n in names {
                    name(&mut s, n);
                }
                for channels in [0, 1, 2, 3, 16, 64, 1024, usize::MAX] {
                    let t = preview_target(&s, channels);
                    assert!(t.width <= MAX_CHANNELS && t.gains.iter().flatten().all(|g| g.is_finite()), "{names:?} {channels}: {t:?}");
                    assert!(t.channels().count() > 0, "{names:?} {channels}: plays nowhere");
                    assert!(t.channels().all(|(c, _)| c < channels.max(1)), "{names:?} on {channels}: {:?}", placed(t));
                }
            }
        }
        // An empty value names no path, also the one without a name.
        let mut s = session(&odd);
        name(&mut s, "");
        assert_eq!(audition_path(&s), None);
        // A name with '=' in it is found whole.
        let mut s = session(&odd);
        name(&mut s, "a=b");
        assert_eq!(audition_path(&s).map(|(i, _)| i), Some(1));
    }

    /// No Output sends previews nowhere, in any case, also with a path of that name in a session
    /// file and on any device.
    #[test]
    fn no_output_plays_previews_nowhere() {
        let mut s = session(&[("Out 1-2", 0, ChannelFormat::Stereo), ("None", 2, ChannelFormat::Stereo)]);
        name(&mut s, "NONE");
        assert!(audition_off(&s) && audition_path(&s).is_none());
        for word in ["no output", " No Output ", "none\n"] {
            assert!(names_no_output(word), "{word:?}");
        }
        assert!(!names_no_output("Nonesuch") && !names_no_output("no outputs"));
        s.edit.flags.clear();
        name(&mut s, " No Output ");
        assert!(audition_off(&s) && preview_target(&s, 8).channels().count() == 0, "stored in other words");
        for channels in [0, 1, 2, 4, 1024] {
            assert_eq!(placed(preview_target(&s, channels)), [], "{channels}");
        }
    }

    #[test]
    fn speakers_past_the_widest_path_fall_back_to_the_first_channel() {
        assert_eq!(placed(PreviewTarget::pair(4, 20, 21, false)), [(4, BOTH)]);
    }

    #[test]
    fn a_path_takes_the_sides_on_its_left_and_right_speakers() {
        let mut s = session(&[("Out 1-2", 0, ChannelFormat::Stereo), ("Mono", 6, ChannelFormat::Mono), ("LCR", 2, ChannelFormat::Lcr)]);
        name(&mut s, "Mono");
        assert_eq!(placed(preview_target(&s, 8)), [(6, BOTH)]);
        s.edit.flags.clear();
        name(&mut s, "LCR");
        assert_eq!(placed(preview_target(&s, 8)), [(2, L), (3, R)]);
        let surround = session(&[("Out 1-6", 0, ChannelFormat::Surround51)]);
        assert_eq!(placed(preview_target(&surround, 8)), [(0, L), (1, R)]);
        assert_eq!(placed(preview_target(&surround, 1)), [(0, BOTH)], "a mono device");
    }

    /// As a stereo track panned to the sides is encoded: both sides in W, and mirrored left and
    /// right in Y, not all of it on the first channel.
    #[test]
    fn an_ambisonics_path_takes_the_preview_encoded_as_a_stereo_track_is() {
        let mut s = session(&[("Out 1-2", 0, ChannelFormat::Stereo), ("FOA", 2, ChannelFormat::Ambisonics(1))]);
        name(&mut s, "FOA");
        let t = preview_target(&s, 8);
        // ACN/SN3D (W Y Z X) of sources at 30 degrees either side.
        let half = 0.5f32;
        let x = 3f32.sqrt() / 2.0;
        let expected = [(2, [1.0, 1.0]), (3, [half, -half]), (5, [x, x])];
        let got = placed(t);
        assert_eq!(got.iter().map(|(c, _)| *c).collect::<Vec<_>>(), expected.map(|(c, _)| c), "{got:?}");
        // (sine and cosine may differ in the last bit between platforms)
        for ((_, g), (_, e)) in got.iter().zip(expected) {
            assert!((g[0] - e[0]).abs() < 1e-6 && (g[1] - e[1]).abs() < 1e-6, "{got:?}");
        }
        let wide = {
            let mut s = s.clone();
            s.outputs[1].format = ChannelFormat::Ambisonics(3);
            preview_target(&s, 32)
        };
        assert_eq!(wide.width, 16);
        assert_eq!(wide.gains[..4], t.gains[..4], "the first order is the same at higher orders");
    }

    #[test]
    fn the_master_faders_set_the_main_paths_level_one_after_the_other() {
        let mut s = Session::default();
        assert_eq!(main_fader_gain(&s, 0), 1.0, "none: as it is");
        for db in [-6.0, -6.0, -40.0] {
            let t = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(t).unwrap().mixer.volume_db = db;
        }
        let off = s.tracks.last().unwrap().id;
        s.track_mut(off).unwrap().inactive = true;
        let gain = main_fader_gain(&s, 0);
        assert!((gain - db_to_gain(-12.0)).abs() < 1e-4, "{gain}");
    }

    /// While the transport stands, the main mix reads a master fader's volume lane where it
    /// stands: a preview on the main path does too, and not where the fader was set.
    #[test]
    fn a_master_faders_volume_automation_is_read_where_the_transport_stands() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let master = s.track_mut(t).unwrap();
        master.mixer.volume_db = 0.0;
        let lane = master.lane_mut(&soundcraft_model::AutoParam::Volume);
        lane.set_point(0, 0.0);
        lane.set_point(96_000, -40.0);
        let at = main_fader_gain(&s, 48_000);
        assert!((at - db_to_gain(-20.0)).abs() < 1e-4, "{at}: the lane where the transport stands");
        assert_eq!(main_fader_gain(&s, 0), 1.0, "and nowhere else");
        s.track_mut(t).unwrap().mixer.automation_mode = soundcraft_model::AutomationMode::Off;
        assert_eq!(main_fader_gain(&s, 48_000), 1.0, "not read: the fader");
    }
}
