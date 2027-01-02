//! Clip List commands.
use super::{CommandSpec, bad, bool_or};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{ClipId, SourceId};
use std::collections::BTreeSet;

const CLEAR: &str = "clip.clear";

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "clip.clear",
        "Clear Clips",
        [],
        Some("Cmd+Shift+B"),
        "{clips?: [id], sources?: [id], with_clips?: bool} — removes clips and audio files from the session (files stay on disk); default: the Clip List selection. A file still used on the timeline, or played by a Sampler or a Convolution Reverb, needs `with_clips: true`, which removes those clips too and leaves the plugin without a file",
        has_list_selection,
        clear
    )]
}

fn has_list_selection(e: &Engine) -> std::result::Result<(), String> {
    let ed = &e.session().edit;
    if ed.selected_clips.is_empty() && ed.selected_sources.is_empty() { Err("select clips or files in the Clip List".into()) } else { Ok(()) }
}

fn ids<'a, T: serde::Deserialize<'a>>(p: &'a Value, key: &str) -> Result<Option<T>> {
    p.get(key).map(|v| T::deserialize(v).map_err(|_| bad(CLEAR, format!("`{key}` must be an array of ids")))).transpose()
}

fn clear(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session();
    let (clips, sources): (BTreeSet<ClipId>, BTreeSet<SourceId>) = match (ids(p, "clips")?, ids(p, "sources")?) {
        (None, None) => (s.edit.selected_clips.iter().copied().collect(), s.edit.selected_sources.iter().copied().collect()),
        (c, f) => (c.unwrap_or_default(), f.unwrap_or_default()),
    };
    let known: BTreeSet<ClipId> = s.all_clips().map(|c| c.id).collect();
    if let Some(c) = clips.iter().find(|c| !known.contains(c)) {
        return Err(bad(CLEAR, format!("no clip with id {c}")));
    }
    let files = sources.iter().map(|f| s.source(*f).ok_or_else(|| bad(CLEAR, format!("no audio file with id {f}")))).collect::<Result<Vec<_>>>()?;
    if clips.is_empty() && files.is_empty() {
        return Err(bad(CLEAR, "nothing to clear: pass `clips` or `sources`, or select them in the Clip List"));
    }
    let with_clips = bool_or(p, "with_clips", false);
    if !with_clips
        && let Some((f, n)) = files.iter().map(|f| (f, s.clips_using(f.id).filter(|c| !clips.contains(&c.id)).count())).find(|(_, n)| *n > 0)
    {
        // Two whole sentences: translations match the full message, so they can't take an English plural "s".
        return Err(bad(
            CLEAR,
            if n == 1 {
                format!("`{}` is used by 1 clip on the timeline; pass `with_clips: true` to remove it too", f.name)
            } else {
                format!("`{}` is used by {n} clips on the timeline; pass `with_clips: true` to remove them too", f.name)
            },
        ));
    }
    if !with_clips
        && let Some((track, plugin)) = crate::plugins_playing(s, &sources).next()
        && let Some(f) = files.iter().find(|f| plugin.sample == Some(f.id))
    {
        return Err(bad(CLEAR, format!("`{}` is played by a plugin on `{}`; pass `with_clips: true` to take it from there too", f.name, track.name)));
    }
    let gone: BTreeSet<ClipId> = clips.iter().copied().chain(sources.iter().flat_map(|f| s.clips_using(*f).map(|c| c.id))).collect();
    let s = e.session_mut();
    for pl in s.tracks.iter_mut().flat_map(|t| t.playlists.iter_mut()) {
        pl.clips.retain(|c| !gone.contains(&c.id));
    }
    crate::edit::forget_performances(s, &gone);
    // A Sampler or a Convolution Reverb that plays one of the removed files has nothing left to play.
    for plugin in s.tracks.iter_mut().flat_map(crate::track_plugins_mut) {
        plugin.sample = plugin.sample.filter(|f| !sources.contains(f));
    }
    s.sources.retain(|f| !sources.contains(&f.id));
    // The room tone plays one of the removed files: nothing is left for it to play.
    if s.room_tone.is_some_and(|t| sources.contains(&t.source)) {
        crate::clip_effects::clear_room_tone(s);
    }
    for f in &sources {
        s.pool.remove(*f);
    }
    s.edit.selected_clips.retain(|c| !gone.contains(c));
    s.edit.selected_sources.retain(|f| !sources.contains(f));
    e.locked_takes.files_cleared(&sources);
    Ok(json!({"clips": gone.len(), "sources": sources.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::FileFormat;

    fn kick(e: &Engine) -> (SourceId, Vec<ClipId>) {
        let s = e.session();
        let f = s.sources.iter().find(|x| x.name == "Kick").map(|x| x.id).unwrap();
        (f, s.clips_using(f).map(|c| c.id).collect())
    }

    #[test]
    fn clearing_a_clip_takes_it_off_the_timeline_and_keeps_its_file() {
        let mut e = crate::demo::demo_engine();
        let (f, clips) = kick(&e);
        let r = e.execute("clip.clear", &json!({"clips": [clips[0]]})).unwrap();
        assert_eq!(r, json!({"clips": 1, "sources": 0}));
        assert!(e.session().find_clip(clips[0]).is_none());
        assert!(e.session().source(f).is_some());
        assert!(e.undo());
        assert!(e.session().find_clip(clips[0]).is_some());
    }

    #[test]
    fn a_file_in_use_stays_unless_its_clips_go_too() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.playlist_duplicate", &json!({"track": "Kick"})).unwrap();
        let (f, clips) = kick(&e);
        assert_eq!(clips.len(), 6);
        let err = e.execute("clip.clear", &json!({"sources": [f]})).unwrap_err();
        assert!(err.to_string().contains("used by 6 clips on the timeline"), "{err}");
        let err = e.execute("clip.clear", &json!({"clips": clips[1..], "sources": [f]})).unwrap_err();
        assert!(err.to_string().contains("used by 1 clip on the timeline"), "{err}");
        let r = e.execute("clip.clear", &json!({"sources": [f], "with_clips": true})).unwrap();
        assert_eq!(r, json!({"clips": 6, "sources": 1}));
        let s = e.session();
        assert!(s.source(f).is_none() && !s.pool.contains(f));
        assert_eq!(s.clips_using(f).count(), 0);
        assert_eq!(e.undo_label(), Some("Clear Clips"));
        assert!(e.undo());
        assert!(e.session().pool.contains(f));
        assert_eq!(e.session().clips_using(f).count(), 6);
    }

    #[test]
    fn removing_the_room_tones_file_forgets_the_room_tone() {
        let mut e = crate::demo::demo_engine();
        let (f, clips) = kick(&e);
        e.execute("clip.effects_set", &json!({"clip": clips[0], "params": {"gain": -6.0}})).unwrap();
        e.execute("edit.room_tone_set", &json!({"clip": clips[0]})).unwrap();
        assert_eq!(e.session().room_tone.map(|t| t.source), Some(f));
        e.execute("clip.clear", &json!({"sources": [f], "with_clips": true})).unwrap();
        assert_eq!(e.session().room_tone, None);
        assert!(!e.session().edit.values.keys().any(|key| key.starts_with("room_tone.fx.")));
        assert!(e.undo());
        assert_eq!(crate::ClipEffects::for_fill(e.session(), 1).unwrap().0, crate::ClipEffects::of(e.session(), clips[0]));
        assert_eq!(e.session().room_tone.map(|t| t.source), Some(f), "undo brings it back with the file");
    }

    #[test]
    fn a_file_that_a_plugin_plays_stays_unless_it_is_taken_from_there_too() {
        let mut e = crate::demo::demo_engine();
        let (f, clips) = kick(&e);
        let playing = |plugin| Some(soundcraft_model::Insert { sample: Some(f), ..soundcraft_model::Insert::new(plugin) });
        let keys = e.session().track_by_name("Keys").unwrap().id;
        let t = e.session_mut().track_mut(keys).unwrap();
        (t.instrument, t.mixer.inserts[0]) = (playing("sampler"), playing("ir_reverb"));
        let samples = |e: &Engine| crate::plugin_sources(e.session().track(keys).unwrap()).collect::<Vec<_>>();
        let err = e.execute("clip.clear", &json!({"clips": clips, "sources": [f]})).unwrap_err();
        assert!(err.to_string().contains("`Kick` is played by a plugin on `Keys`"), "{err}");
        assert_eq!(samples(&e), [f, f]);
        e.execute("clip.clear", &json!({"clips": clips, "sources": [f], "with_clips": true})).unwrap();
        assert!(samples(&e).is_empty());
        assert!(e.undo());
        assert_eq!(samples(&e), [f, f]);
    }

    #[test]
    fn listing_a_files_clips_too_is_enough() {
        let mut e = crate::demo::demo_engine();
        let (f, clips) = kick(&e);
        let r = e.execute("clip.clear", &json!({"clips": clips, "sources": [f]})).unwrap();
        assert_eq!(r, json!({"clips": 3, "sources": 1}));
    }

    #[test]
    fn the_clip_list_selection_is_the_default_target() {
        let mut e = crate::demo::demo_engine();
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
        let f = crate::io::add_source(e.session_mut(), "Spare", buf, None, FileFormat::Wav);
        let (_, clips) = kick(&e);
        e.execute("edit.select", &json!({"clips": [clips[0]]})).unwrap();
        let r = e.execute("edit.select", &json!({"sources": [f, f, 999_999]})).unwrap();
        assert_eq!(r["sources"], json!([f]));
        assert_eq!(r["clips"], json!([]));
        let r = e.execute("edit.select", &json!({"clips": [clips[0]]})).unwrap();
        assert_eq!(r["sources"], json!([]));
        e.execute("clip.clear", &json!({})).unwrap();
        assert!(e.session().find_clip(clips[0]).is_none());
        assert!(e.session().edit.selected_clips.is_empty());
        e.execute("edit.select", &json!({"sources": [f]})).unwrap();
        e.execute("clip.clear", &json!({})).unwrap();
        assert!(e.session().source(f).is_none());
        assert!(e.session().edit.selected_sources.is_empty());
    }

    #[test]
    fn bad_targets_are_errors() {
        let mut e = crate::demo::demo_engine();
        for p in [
            json!({}),
            json!({"clips": []}),
            json!({"clips": [999_999]}),
            json!({"sources": [999_999]}),
            json!({"sources": "Kick"}),
            json!({"clips": [-1]}),
        ] {
            assert!(e.execute("clip.clear", &p).is_err(), "{p}");
        }
    }

    #[test]
    fn deselect_all_clears_the_clip_list_selection() {
        let mut e = crate::demo::demo_engine();
        let (f, _) = kick(&e);
        e.execute("edit.select", &json!({"sources": [f]})).unwrap();
        e.execute("edit.select_none", &json!({})).unwrap();
        assert!(e.session().edit.selected_sources.is_empty());
    }
}
