//! The Spectral Editor's end in the session: a clip's own sound for the desktop app to edit, and the edited one put back,
//! with the layers taken out of it on tracks of their own.

use super::unmix::ClipSound;
use super::{CommandSpec, bad};
use crate::{Engine, EngineError, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, Clip, ClipContent, ClipId, Session, TrackKind};

const PLACE: &str = "clip.spectral_place";

/// A clip's sound as it was edited.
#[derive(Debug, Clone)]
pub struct SpectralClip {
    /// The clip [`source_sound`] was given.
    pub clip: ClipId,
    pub was: Clip,
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
    /// What was taken out of it, by name, each as long as the clip.
    pub layers: Vec<(String, Vec<Vec<f32>>)>,
}

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "clip.spectral_place",
        "Apply Spectral Edits",
        [],
        None,
        "{} — puts the sound edited in the desktop app's Spectral Editor (`ui.spectral`) in place of its clip's, which keeps its gain, fades and effects, and each layer on a new track under it. Returns {clip, tracks}",
        |e| if e.spectral.is_some() { Ok(()) } else { Err("nothing was edited in the Spectral Editor".into()) },
        place
    )]
}

/// The sound of `clip` without its gain, fades and effects, which it keeps; also of a muted clip. An error says why there
/// is none.
pub fn source_sound(s: &Session, clip: ClipId, longest: f64) -> Result<ClipSound> {
    const ID: &str = "ui.spectral";
    let (track, c) = s.find_clip(clip).map(|(t, c)| (t, c.clone())).ok_or_else(|| bad(ID, "that clip is gone"))?;
    if !c.is_audio() {
        return Err(bad(ID, "select an audio clip"));
    }
    let max = (longest * s.sample_rate.as_f64()) as usize;
    crate::io::refuse_longer(s, ID, &c.name, "edit", c.length, max)?;
    crate::io::refuse_missing_clip(s, ID, &c)?;
    let (range, name) = (c.range(), c.name.clone());
    let mut alone = s.clone();
    alone.edit.set_flag(&format!("clip_fx.bypass.{}", clip.0), true);
    if let Some(list) = alone.track_mut(track).and_then(|t| t.playlist_mut()) {
        let bare = Clip { muted: false, gain_db: 0.0, gain_env: Vec::new(), fade_in: Default::default(), fade_out: Default::default(), ..c };
        list.clips = vec![bare];
    }
    let channels = crate::io::render_track_checked(&alone, track, range, &name, soundcraft_mix::render_clips)?;
    if channels.is_empty() || channels.iter().any(|c| c.len() as i64 != range.len()) {
        return Err(EngineError::Internal(ID.into(), "the clip rendered the wrong length".into()));
    }
    Ok(ClipSound { clip, track, range, rate: s.sample_rate.hz(), channels })
}

/// Whether the sound [`source_sound`] gave of `was` is still that of `now`: it may have moved, or have other fades.
pub fn sounds_as_before(was: &Clip, now: &Clip) -> bool {
    was.content == now.content && was.length == now.length && was.stretch == now.stretch
}

fn place(e: &mut Engine, _: &Value) -> Result<Value> {
    let SpectralClip { clip, was, rate, channels, layers } =
        e.spectral.take().ok_or_else(|| bad(PLACE, "nothing was edited in the Spectral Editor"))?;
    if rate != e.session().sample_rate.hz() {
        return Err(bad(PLACE, "the session's sample rate was changed meanwhile"));
    }
    let (track, now) = e.session().find_clip(clip).map(|(t, c)| (t, c.clone())).ok_or_else(|| bad(PLACE, "that clip is gone"))?;
    let fits = |sound: &[Vec<f32>]| !sound.is_empty() && sound.iter().all(|c| c.len() as i64 == now.length);
    if !sounds_as_before(&was, &now) || !fits(&channels) || !layers.iter().all(|(_, sound)| fits(sound)) {
        return Err(bad(PLACE, "the clip was changed meanwhile"));
    }
    super::audiosuite::replace(e, (track, clip), &now, "Spectral", channels, true);
    let folder = crate::io::RenderFolder::for_session(e);
    let s = e.session_mut();
    let (mut under, mut tracks) = (track, Vec::new());
    for (layer, channels) in layers {
        let name = s.track(track).map_or_else(|| layer.clone(), |t| format!("{} - {layer}", t.name));
        let new = s.add_track(TrackKind::Audio, ChannelFormat::for_channels(channels.len()), Some(&name));
        crate::no_input::assign_first_input(s, new);
        let source = crate::io::add_rendered(s, folder.as_ref(), &name, AudioBuffer { sample_rate: rate, channels });
        let id = s.new_clip_id();
        // The clip's gain and fades are the layer's too: together they sound as the clip did.
        let own = Clip { id, name, content: ClipContent::Audio { source, offset: 0 }, stretch: 1.0, ..now.clone() };
        crate::edit::place_clip(s, new, own);
        copy_effects(s, clip, id);
        super::unmix::put_under(s, new, track, under);
        under = new;
        tracks.push(new);
    }
    Ok(json!({"clip": clip.0, "tracks": tracks}))
}

fn copy_effects(s: &mut Session, from: ClipId, to: ClipId) {
    let own = format!("clip_fx.{}.", from.0);
    let copied: Vec<(String, f64)> =
        s.edit.values.iter().filter_map(|(k, v)| Some((format!("clip_fx.{}.{}", to.0, k.strip_prefix(&own)?), *v))).collect();
    s.edit.values.extend(copied);
    if s.edit.flag(&format!("clip_fx.bypass.{}", from.0)) {
        s.edit.set_flag(&format!("clip_fx.bypass.{}", to.0), true);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use soundcraft_time::Range;

    fn session() -> (Engine, ClipId) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Song"));
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Below"));
        let sound = |g: f32| (0..9000).map(|i| (i as f32 * 0.03).sin() * g).collect::<Vec<f32>>();
        let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![sound(0.5), sound(0.3)] };
        let source = crate::io::add_source(s, "song.wav", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        let mut clip = Clip { gain_db: -6.0, ..Clip::audio(id, "Song", source, 1000, 4000, 6000) };
        clip.fade_in.len = 500;
        crate::edit::place_clip(s, t, clip);
        s.edit.values.insert(format!("clip_fx.{}.gain", id.0), 3.0);
        (e, id)
    }

    fn heard(e: &Engine) -> Vec<Vec<f32>> {
        soundcraft_mix::render_range(e.session(), Range::new(0, 12_000), 512)
    }

    fn apart(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
        a.iter().flatten().zip(b.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn a_clip_put_back_with_a_layer_sounds_as_it_did_and_undoes_in_one_step() {
        let (mut e, clip) = session();
        let before = heard(&e);
        assert!(before.iter().flatten().any(|x| x.abs() > 0.1));
        let sound = source_sound(e.session(), clip, 60.0).unwrap();
        // Bare: at its own level from its first sample on.
        assert!((sound.channels[0][0] - (1000.0_f32 * 0.03).sin() * 0.5).abs() < 1e-5);
        let was = e.session().find_clip(clip).unwrap().1.clone();
        let share = |g: f32| sound.channels.iter().map(|c| c.iter().map(|x| x * g).collect()).collect::<Vec<Vec<f32>>>();
        let edited = SpectralClip { clip, was, rate: sound.rate, channels: share(0.25), layers: vec![("Layer 1".into(), share(0.75))] };
        e.offer_spectral(edited.clone());
        let reply = e.execute(PLACE, &json!({})).unwrap();
        assert_eq!(reply["tracks"].as_array().unwrap().len(), 1);
        let names: Vec<_> = e.session().tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Song", "Song - Layer 1", "Below"]);
        let now = e.session().find_clip(clip).unwrap().1;
        assert_eq!((now.gain_db, now.fade_in.len, now.start, now.length), (-6.0, 500, 4000, 6000));
        assert!(apart(&before, &heard(&e)) < 1e-5, "{}", apart(&before, &heard(&e)));
        // The sound there now isn't the one this was made from.
        e.offer_spectral(edited);
        assert!(e.execute(PLACE, &json!({})).unwrap_err().to_string().contains("changed meanwhile"));
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().tracks.len(), 2);
        assert_eq!(heard(&e), before);
    }

    #[test]
    fn what_cannot_be_edited_is_said() {
        let (mut e, clip) = session();
        assert!(source_sound(e.session(), clip, 0.01).unwrap_err().to_string().contains("too long"));
        assert!(source_sound(e.session(), ClipId(9999), 60.0).is_err());
        assert!(e.execute(PLACE, &json!({})).is_err());
    }
}
