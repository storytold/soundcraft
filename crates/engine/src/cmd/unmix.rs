//! Unmix to Tracks: the parts a clip was separated into (`soundcraft-unmix`, which the app runs off the UI thread) become
//! tracks of their own under the clip's.

use super::{CommandSpec, bad};
use crate::{Engine, EngineError, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, Clip, ClipId, Session, Track, TrackId, TrackKind};
use soundcraft_time::Range;

const PLACE: &str = "clip.unmix_place";

/// What a clip sounds like by itself, before its track's plugins and fader: the sound to unmix.
#[derive(Debug, Clone)]
pub struct ClipSound {
    pub clip: ClipId,
    pub track: TrackId,
    pub range: Range,
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
}

/// The parts of a [`ClipSound`] by name, for the next `clip.unmix_place`.
#[derive(Debug, Clone)]
pub struct UnmixedClip {
    pub clip: ClipId,
    pub track: TrackId,
    pub range: Range,
    pub rate: u32,
    pub parts: Vec<(String, Vec<Vec<f32>>)>,
}

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "clip.unmix_place",
        "Unmix to Tracks",
        [],
        None,
        "{mute?: true} — places the parts the desktop app separated a clip into (`ui.unmix`) on new tracks under the clip's, where the clip is; `mute` silences the clip itself. Returns {tracks, muted}",
        |e| if e.unmixed.is_some() { Ok(()) } else { Err("no clip was unmixed".into()) },
        place
    )]
}

/// The sound of `clip` with its gain, fades and effects; also of a muted clip. An error says why it can't be unmixed.
pub fn clip_sound(s: &Session, clip: ClipId, longest: f64) -> Result<ClipSound> {
    const ID: &str = "ui.unmix";
    let (track, c) = s.find_clip(clip).map(|(t, c)| (t, c.clone())).ok_or_else(|| bad(ID, "that clip is gone"))?;
    if !c.is_audio() {
        return Err(bad(ID, "select an audio clip"));
    }
    if s.track(track).is_none_or(|t| t.channels() > 2) {
        return Err(bad(ID, "only mono and stereo sound can be unmixed"));
    }
    let range = Range::new(c.start.max(0), c.end());
    let max = (longest * s.sample_rate.as_f64()) as usize;
    crate::io::refuse_longer(s, ID, &c.name, "unmix", range.len(), max)?;
    crate::io::refuse_missing_clip(s, ID, &c)?;
    let name = c.name.clone();
    let mut alone = s.clone();
    if let Some(list) = alone.track_mut(track).and_then(Track::playlist_mut) {
        list.clips = vec![Clip { muted: false, ..c }];
    }
    let channels = crate::io::render_track_checked(&alone, track, range, &name, soundcraft_mix::render_clips)?;
    if channels.iter().any(|c| c.len() as i64 != range.len()) {
        return Err(EngineError::Internal(ID.into(), "the clip rendered the wrong length".into()));
    }
    Ok(ClipSound { clip, track, range, rate: s.sample_rate.hz(), channels })
}

fn place(e: &mut Engine, p: &Value) -> Result<Value> {
    let UnmixedClip { clip, track, range, rate, parts } = e.unmixed.take().ok_or_else(|| bad(PLACE, "no clip was unmixed"))?;
    if rate != e.session().sample_rate.hz() {
        return Err(bad(PLACE, "the session's sample rate was changed meanwhile"));
    }
    let mute = p.get("mute").and_then(Value::as_bool).unwrap_or(true);
    let folder = crate::io::RenderFolder::for_session(e);
    let s = e.session_mut();
    let from = s.track(track).cloned();
    let mut under = track;
    let mut tracks = Vec::new();
    for (part, channels) in parts {
        let format = if channels.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
        let name = from.as_ref().map_or_else(|| part.clone(), |t| format!("{} - {part}", t.name));
        let new = s.add_track(TrackKind::Audio, format, Some(&name));
        crate::no_input::assign_first_input(s, new);
        let source = crate::io::add_rendered(s, folder.as_ref(), &name, AudioBuffer { sample_rate: rate, channels });
        let id = s.new_clip_id();
        crate::edit::place_clip(s, new, Clip::audio(id, name, source, 0, range.start, range.len()));
        put_under(s, new, track, under);
        under = new;
        tracks.push(new);
    }
    let muted = mute && s.find_clip_mut(clip).is_some_and(|c| !std::mem::replace(&mut c.muted, true));
    s.edit.selected_tracks.clone_from(&tracks);
    s.edit.selected_clips.clear();
    Ok(json!({"tracks": tracks, "muted": muted}))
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

    fn session() -> (Engine, ClipId, TrackId) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Song"));
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Below"));
        let sound = |g: f32| (0..9000).map(|i| (i as f32 * 0.03).sin() * g).collect::<Vec<f32>>();
        let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![sound(0.5), sound(0.3)] };
        let source = crate::io::add_source(s, "song.wav", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        let clip = Clip { gain_db: -6.0, ..Clip::audio(id, "Song", source, 1000, 4000, 6000) };
        crate::edit::place_clip(s, t, clip);
        s.track_mut(t).unwrap().mixer.volume_db = -3.0;
        (e, id, t)
    }

    #[test]
    fn the_parts_sound_like_the_clip_did_and_undo_in_one_step() {
        let (mut e, clip, track) = session();
        let before = soundcraft_mix::render_range(e.session(), Range::new(0, 12_000), 512);
        let sound = clip_sound(e.session(), clip, 60.0).unwrap();
        assert_eq!((sound.range, sound.channels.len()), (Range::new(4000, 10_000), 2));
        let share = |g: f32| sound.channels.iter().map(|c| c.iter().map(|x| x * g).collect()).collect::<Vec<Vec<f32>>>();
        let ClipSound { range, rate, .. } = sound;
        e.offer_unmixed(UnmixedClip { clip, track, range, rate, parts: vec![("Vocals".into(), share(0.25)), ("Other".into(), share(0.75))] });
        e.execute(PLACE, &json!({})).unwrap();
        let names: Vec<_> = e.session().tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Song", "Song - Vocals", "Song - Other", "Below"]);
        let after = soundcraft_mix::render_range(e.session(), Range::new(0, 12_000), 512);
        let apart = before.iter().flatten().zip(after.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(apart < 1e-5, "{apart}");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().tracks.len(), 2);
        assert!(!e.session().find_clip(clip).unwrap().1.muted);
    }

    #[test]
    fn what_cannot_be_unmixed_is_said() {
        let (mut e, clip, _) = session();
        assert!(clip_sound(e.session(), clip, 0.01).unwrap_err().to_string().contains("too long"));
        assert!(clip_sound(e.session(), ClipId(9999), 60.0).is_err());
        assert!(e.execute(PLACE, &json!({})).is_err());
    }
}
