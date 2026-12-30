//! What one clip sounds like by itself, for what listens to it off the UI thread, and a new track beneath another.

use super::bad;
use crate::{EngineError, Result};
use orion_model::{Clip, ClipId, Session, Track, TrackId};
use orion_time::Range;

/// What its errors name as the command.
pub const CLIP_SOUND: &str = "clip.sound";

/// What a clip sounds like by itself, before its track's plugins and fader.
#[derive(Debug, Clone)]
pub struct ClipSound {
    pub clip: ClipId,
    pub track: TrackId,
    pub range: Range,
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
}

/// The sound of `clip` with its gain, fades and effects; also of a muted clip. An error says why there is none.
pub fn clip_sound(s: &Session, clip: ClipId, longest: f64) -> Result<ClipSound> {
    const ID: &str = CLIP_SOUND;
    let (track, c) = s.find_clip(clip).map(|(t, c)| (t, c.clone())).ok_or_else(|| bad(ID, "that clip is gone"))?;
    if !c.is_audio() {
        return Err(bad(ID, "select an audio clip"));
    }
    if s.track(track).is_none_or(|t| t.channels() > 2) {
        return Err(bad(ID, "only mono and stereo sound can be used"));
    }
    let range = Range::new(c.start.max(0), c.end());
    let max = (longest * s.sample_rate.as_f64()) as usize;
    crate::io::refuse_longer(s, ID, &c.name, "listen to", range.len(), max)?;
    crate::io::refuse_missing_clip(s, ID, &c)?;
    let name = c.name.clone();
    let mut alone = s.clone();
    if let Some(list) = alone.track_mut(track).and_then(Track::playlist_mut) {
        list.clips = vec![Clip { muted: false, ..c }];
    }
    let channels = crate::io::render_track_checked(&alone, track, range, &name, orion_mix::render_clips)?;
    if channels.iter().any(|c| c.len() as i64 != range.len()) {
        return Err(EngineError::Internal(ID.into(), "the clip rendered the wrong length".into()));
    }
    Ok(ClipSound { clip, track, range, rate: s.sample_rate.hz(), channels })
}

/// Puts the track `new` beneath `under`, at the level and place in the mix of `like`.
pub(super) fn put_under(s: &mut Session, new: TrackId, like: TrackId, under: TrackId) {
    let from = s.track(like).cloned();
    let Some(at) = s.track_index(new) else { return };
    let mut track = s.tracks.remove(at);
    if let Some(from) = from {
        track.folder = from.folder;
        track.mixer.volume_db = from.mixer.volume_db;
        if from.mixer.pan.len() == track.mixer.pan.len() {
            track.mixer.pan = from.mixer.pan;
        }
        track.mixer.output = from.mixer.output;
    }
    let at = s.track_index(under).map_or(s.tracks.len(), |i| i + 1);
    s.tracks.insert(at.min(s.tracks.len()), track);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Engine;
    use craft_audio::AudioBuffer;
    use orion_model::{ChannelFormat, TrackKind};

    fn session() -> (Engine, ClipId) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Song"));
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Below"));
        let sound = |g: f32| (0..9000).map(|i| (i as f32 * 0.03).sin() * g).collect::<Vec<f32>>();
        let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![sound(0.5), sound(0.3)] };
        let source = crate::io::add_source(s, "song.wav", buf, None, orion_model::FileFormat::Wav);
        let id = s.new_clip_id();
        let clip = Clip { gain_db: -6.0, ..Clip::audio(id, "Song", source, 1000, 4000, 6000) };
        crate::edit::place_clip(s, t, clip);
        s.track_mut(t).unwrap().mixer.volume_db = -3.0;
        (e, id)
    }

    #[test]
    fn a_clip_is_heard_alone_and_what_cannot_be_heard_is_said() {
        let (e, clip) = session();
        let sound = clip_sound(e.session(), clip, 60.0).unwrap();
        assert_eq!((sound.range, sound.channels.len()), (Range::new(4000, 10_000), 2));
        let peak = sound.channels[0].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - 0.5 * 10f32.powf(-6.0 / 20.0)).abs() < 0.01, "with its gain, and without the track's: {peak}");
        assert!(clip_sound(e.session(), clip, 0.01).unwrap_err().to_string().contains("too long"));
        assert!(clip_sound(e.session(), ClipId(9999), 60.0).is_err());
    }
}
