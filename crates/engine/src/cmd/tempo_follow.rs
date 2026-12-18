//! Tick-timebase tracks follow the tempo map: when the tempo changes, their clips keep their
//! musical positions instead of their sample positions.

use super::{ClipId, Engine, Result, Samples, Value};
use soundcraft_model::{ClipContent, Session, TrackId};
use soundcraft_time::TempoMap;
use std::collections::HashSet;

#[derive(Clone, Copy)]
struct ClipAddress {
    track: TrackId,
    playlist: usize,
    id: ClipId,
}

struct PendingStretch {
    at: ClipAddress,
    length: Samples,
    varispeed: bool,
}

fn clip_at(s: &Session, at: ClipAddress) -> Option<&soundcraft_model::Clip> {
    s.track(at.track)?.playlists.get(at.playlist)?.clip(at.id)
}

fn clip_at_mut(s: &mut Session, at: ClipAddress) -> Option<&mut soundcraft_model::Clip> {
    s.track_mut(at.track)?.playlists.get_mut(at.playlist)?.clip_mut(at.id)
}

/// Run a tempo edit, then re-anchor the clips on tick-timebase tracks to the new tempo map.
pub(super) fn following_tempo(e: &mut Engine, edit: impl FnOnce(&mut Engine) -> Result<Value>) -> Result<Value> {
    let old = e.session().tempo.clone();
    let out = edit(e)?;
    follow_tempo(e.session_mut(), &old)?;
    Ok(out)
}

/// Move the clips of every tick-timebase track from where `old` put them to where the session's
/// tempo map puts the same musical positions. MIDI clips and audio on Elastic Audio tracks also
/// keep their length in ticks: audio is re-stretched to fit, and Varispeed tracks change speed.
/// Audio on other tracks keeps its length in samples, so where the move leaves it running into the
/// next clip, it is trimmed to where that clip starts. Overlaps that were already there (crossfades)
/// are left alone.
pub(super) fn follow_tempo(s: &mut Session, old: &TempoMap) -> Result<()> {
    if *old == s.tempo {
        return Ok(());
    }
    let sr = s.sample_rate;
    let new = s.tempo.clone();
    let overlapping = overlapping_pairs(s);
    // Audio that must be stretched once every clip has moved.
    let mut stretch: Vec<PendingStretch> = Vec::new();
    for tr in s.tracks.iter_mut().filter(|t| t.ticks_timebase && t.kind.has_playlist()) {
        let track = tr.id;
        let algorithm = tr.elastic.clone();
        for (playlist, pl) in tr.playlists.iter_mut().enumerate() {
            for c in pl.clips.iter_mut().filter(|c| !c.time_locked) {
                let t0 = old.samples_to_ticks_f(c.start, sr);
                let t1 = old.samples_to_ticks_f(c.start.saturating_add(c.length), sr);
                let start = new.ticks_f_to_samples(t0, sr).max(0);
                let length = (new.ticks_f_to_samples(t1, sr) - start).max(1);
                c.start = start;
                match (&c.content, algorithm.as_deref()) {
                    (ClipContent::Midi { .. }, _) => c.length = length,
                    (ClipContent::Audio { .. }, Some(alg)) if length != c.length => {
                        stretch.push(PendingStretch { at: ClipAddress { track, playlist, id: c.id }, length, varispeed: alg == "varispeed" })
                    }
                    _ => {}
                }
            }
            pl.sort();
        }
    }
    for pending in stretch {
        // Audio that cannot be rendered (its source is offline) changes speed instead, so the clip
        // still ends where the next musical position begins. A stretch the renderer refuses fails
        // the command, which restores the document.
        let warped = !pending.varispeed
            && super::clip::warp_clip_in_playlist(s, pending.at.track, pending.at.playlist, pending.at.id, |base| {
                pending.length as f64 / base.length as f64
            })?;
        // A clamped warp ends short of the target.
        let off_target = clip_at(s, pending.at).is_some_and(|c| (c.length - pending.length).abs() > 2);
        if !warped || off_target {
            change_speed(s, pending.at, pending.length);
        }
    }
    trim_new_overlaps(s, &overlapping);
    Ok(())
}

/// Neighbouring clips of the tick-timebase tracks that overlap (crossfaded edits).
fn overlapping_pairs(s: &Session) -> HashSet<(ClipId, ClipId)> {
    let mut pairs = HashSet::new();
    for tr in s.tracks.iter().filter(|t| t.ticks_timebase && t.kind.has_playlist()) {
        for pl in &tr.playlists {
            pairs.extend(pl.clips.windows(2).filter(|w| w[0].end() > w[1].start).map(|w| (w[0].id, w[1].id)));
        }
    }
    pairs
}

/// Trim a clip that now runs into the next one, unless the two overlapped before the tempo change.
fn trim_new_overlaps(s: &mut Session, overlapping: &HashSet<(ClipId, ClipId)>) {
    let values = &mut s.edit.values;
    for tr in s.tracks.iter_mut().filter(|t| t.ticks_timebase && t.kind.has_playlist()) {
        for pl in &mut tr.playlists {
            pl.sort();
            for i in 0..pl.clips.len().saturating_sub(1) {
                let (Some(a), Some(b)) = (pl.clips.get(i), pl.clips.get(i + 1)) else { continue };
                if a.end() > b.start && b.start > a.start && !a.time_locked && !overlapping.contains(&(a.id, b.id)) {
                    let next_start = b.start;
                    if let Some(a) = pl.clips.get_mut(i) {
                        let before = a.length;
                        a.trim_end_to(next_start);
                        trim_warp_source(values, a.id, before - a.length);
                    }
                }
            }
        }
    }
}

/// A trimmed warped clip must not get its cut audio back when it is re-warped from the original:
/// shorten the stored source span by the trimmed samples, converted through the stored ratio.
fn trim_warp_source(values: &mut std::collections::BTreeMap<String, f64>, id: ClipId, trimmed: Samples) {
    let key = |k: &str| format!("elastic.{}.{k}", id.0);
    let (Some(&len), Some(&ratio)) = (values.get(&key("len")), values.get(&key("ratio"))) else { return };
    if trimmed > 0 && ratio > 0.0 {
        values.insert(key("len"), (len - trimmed as f64 / ratio).max(1.0).round());
    }
}

/// Give a clip a new length by changing its speed, without rendering.
fn change_speed(s: &mut Session, at: ClipAddress, length: Samples) {
    if let Some(c) = clip_at_mut(s, at) {
        c.stretch = if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 } * length as f64 / c.length.max(1) as f64;
        c.length = length;
        c.clamp_fades();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use soundcraft_model::{ChannelFormat, SourceId, TrackId, TrackKind};

    const SOURCE_LEN: usize = 96_000;

    #[test]
    fn tick_audio_clips_follow_a_slower_tempo() {
        let (mut e, _, ids) = engine_with_clips(Some("rhythmic"));
        let before: Vec<(Samples, Samples)> = ids.iter().map(|id| span(&e, *id)).collect();
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        for (id, (start, length)) in ids.iter().zip(before) {
            let (new_start, new_length) = span(&e, *id);
            // 120 → 60 bpm: everything takes twice as long.
            assert!((new_start - start * 2).abs() <= 2, "start {start} became {new_start}");
            assert!((new_length - length * 2).abs() <= 2, "length {length} became {new_length}");
        }
    }

    #[test]
    fn elastic_clips_do_not_overlap_after_a_tempo_change() {
        let (mut e, _, ids) = engine_with_clips(Some("polyphonic"));
        e.execute("event.tempo", &json!({"bpm": 54.0})).unwrap();
        let (a_start, a_len) = span(&e, ids[0]);
        let (b_start, _) = span(&e, ids[1]);
        assert!(a_start + a_len <= b_start + 2, "first clip ends at {} after the second starts at {b_start}", a_start + a_len);
        assert_eq!(e.session().find_clip(ids[1]).unwrap().1.start, b_start);
    }

    #[test]
    fn varispeed_clips_change_speed_with_the_tempo() {
        let (mut e, _, ids) = engine_with_clips(Some("varispeed"));
        let (_, length) = span(&e, ids[0]);
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        let c = e.session().find_clip(ids[0]).unwrap().1.clone();
        assert!((c.length - length * 2).abs() <= 2);
        assert!((c.stretch - 2.0).abs() < 1e-3, "stretch {}", c.stretch);
    }

    #[test]
    fn tick_clips_without_elastic_audio_move_but_keep_their_length() {
        let (mut e, _, ids) = engine_with_clips(None);
        let (start, length) = span(&e, ids[1]);
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        let (new_start, new_length) = span(&e, ids[1]);
        assert!((new_start - start * 2).abs() <= 2);
        assert_eq!(new_length, length);
    }

    #[test]
    fn sample_timebase_tracks_stay_put() {
        let (mut e, t, ids) = engine_with_clips(Some("rhythmic"));
        e.session_mut().track_mut(t).unwrap().ticks_timebase = false;
        let before = span(&e, ids[1]);
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        assert_eq!(span(&e, ids[1]), before);
    }

    #[test]
    fn a_dragged_tempo_does_not_degrade_the_audio_each_step() {
        let (mut e, _, ids) = engine_with_clips(Some("rhythmic"));
        for bpm in [118.0, 110.0, 90.0, 70.0, 54.0] {
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        }
        let (_, length) = span(&e, ids[0]);
        let expected = (SOURCE_LEN as f64 / 2.0 * 120.0 / 54.0).round() as Samples;
        assert!((length - expected).abs() <= 4, "length {length}, expected {expected}");
        // Every step stretched the original, not the previous render.
        e.execute("clip.remove_warp", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(span(&e, ids[0]).1, SOURCE_LEN as Samples / 2);
    }

    #[test]
    fn removing_a_tempo_change_brings_the_clips_back() {
        let (mut e, _, ids) = engine_with_clips(Some("rhythmic"));
        let before: Vec<(Samples, Samples)> = ids.iter().map(|id| span(&e, *id)).collect();
        e.execute("event.tempo", &json!({"bpm": 60.0, "at": 12_000})).unwrap();
        assert_ne!(span(&e, ids[1]), before[1]);
        e.execute("event.tempo_remove", &json!({"at": 12_000})).unwrap();
        for (id, (start, length)) in ids.iter().zip(before) {
            let (new_start, new_length) = span(&e, *id);
            assert!((new_start - start).abs() <= 2, "start {start} became {new_start}");
            assert!((new_length - length).abs() <= 2, "length {length} became {new_length}");
        }
    }

    #[test]
    fn identifying_the_beat_moves_the_clips_with_the_new_tempo() {
        let (mut e, _, ids) = engine_with_clips(None);
        let (start, _) = span(&e, ids[1]);
        e.execute("event.identify_beat", &json!({"start": 0, "end": 192_000, "bars": 1})).unwrap();
        // One bar over four seconds is 60 bpm, half the demo's 120.
        assert!((span(&e, ids[1]).0 - start * 2).abs() <= 2);
    }

    #[test]
    fn a_stretch_that_cannot_render_refuses_the_tempo_change() {
        let (mut e, _, ids) = engine_with_clips(Some("rhythmic"));
        let (tempo, before) = (e.session().tempo.clone(), ids.iter().map(|id| span(&e, *id)).collect::<Vec<_>>());
        // 120 → 5 bpm would stretch the audio 24 times, past what the renderer supports.
        assert!(e.execute("event.tempo", &json!({"bpm": 5.0})).is_err());
        assert!(e.session().tempo == tempo);
        assert_eq!(ids.iter().map(|id| span(&e, *id)).collect::<Vec<_>>(), before);
    }

    #[test]
    fn offline_audio_follows_the_tempo_without_overlapping() {
        let (mut e, _, ids) = engine_with_clips(Some("rhythmic"));
        let source = e.session().pool.ids().next().unwrap();
        e.session_mut().pool.remove(source);
        e.execute("event.tempo", &json!({"bpm": 240.0})).unwrap();
        let (a_start, a_len) = span(&e, ids[0]);
        let (b_start, _) = span(&e, ids[1]);
        assert!(a_start + a_len <= b_start + 2, "first clip ends at {} after the second starts at {b_start}", a_start + a_len);
    }

    #[test]
    fn a_faster_tempo_trims_audio_that_would_run_into_the_next_clip() {
        let (mut e, _, ids) = engine_with_clips(None);
        let (start, length) = span(&e, ids[0]);
        e.execute("event.tempo", &json!({"bpm": 240.0})).unwrap();
        let (a_start, a_len) = span(&e, ids[0]);
        let (b_start, b_len) = span(&e, ids[1]);
        // Twice as fast: the second clip moves to half its position, the first keeps its start.
        assert_eq!(a_start, start);
        assert!((b_start - SOURCE_LEN as Samples / 4).abs() <= 2, "second clip at {b_start}");
        assert_eq!(a_start + a_len, b_start, "first clip is trimmed to where the second starts (was {length} long)");
        assert_eq!(b_len, SOURCE_LEN as Samples / 2, "the later clip keeps its length");
    }

    #[test]
    fn a_crossfade_that_was_already_there_is_not_trimmed() {
        let (mut e, _, ids) = engine_with_clips(None);
        let c = e.session_mut().find_clip_mut(ids[1]).unwrap();
        c.start -= 8_000;
        let before = span(&e, ids[0]);
        e.execute("event.tempo", &json!({"bpm": 240.0})).unwrap();
        assert_eq!(span(&e, ids[0]), before);
    }

    #[test]
    fn a_clamped_warp_still_reaches_the_tempo_length() {
        let (mut e, _, ids) = engine_with_clips(Some("rhythmic"));
        // A clip already at half speed without elastic metadata (as clip.conform_to_tempo leaves it).
        for id in &ids {
            e.session_mut().find_clip_mut(*id).unwrap().stretch = 0.5;
        }
        let (_, length) = span(&e, ids[0]);
        e.execute("event.tempo", &json!({"bpm": 5.0})).unwrap();
        let expected = length * 24;
        assert!((span(&e, ids[0]).1 - expected).abs() <= 2, "length {}, expected {expected}", span(&e, ids[0]).1);
    }

    #[test]
    fn trimming_a_warped_clip_shortens_its_stored_source_span() {
        let mut values = std::collections::BTreeMap::new();
        let id = ClipId(7);
        values.insert("elastic.7.len".to_string(), 48_000.0);
        values.insert("elastic.7.ratio".to_string(), 2.0);
        // 20 000 rendered samples cut from a clip stretched twice: 10 000 source samples go.
        trim_warp_source(&mut values, id, 20_000);
        assert_eq!(values["elastic.7.len"], 38_000.0);
        assert_eq!(values["elastic.7.ratio"], 2.0);
        // A clip that was never warped has nothing to update.
        trim_warp_source(&mut values, ClipId(8), 100);
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn inactive_elastic_playlist_is_warped_for_slower_and_faster_tempos() {
        for bpm in [60.0, 240.0] {
            let (mut e, t, _) = engine_with_clips(Some("rhythmic"));
            let alternates = add_inactive_alternate(&mut e, t);
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            e.execute("track.playlist_select", &json!({"track": t.0, "index": 1})).unwrap();

            for (id, start, length, source, _offset) in &alternates {
                let c = e.session().find_clip(*id).unwrap().1.clone();
                assert!((c.start - scaled(*start, bpm)).abs() <= 2, "bpm {bpm}: start {} from {start}", c.start);
                assert!((c.length - scaled(*length, bpm)).abs() <= 2, "bpm {bpm}: length {} from {length}", c.length);
                assert!((c.stretch - 1.0).abs() < 1e-3, "bpm {bpm}: stretch {}", c.stretch);
                let rendered = c.source().unwrap();
                assert_ne!(rendered, *source, "bpm {bpm}: the elastic render replaces the source");
                assert!(e.session().source(rendered).is_some(), "bpm {bpm}: the rendered source is retained");
                assert!(e.session().edit.values.contains_key(&format!("elastic.{}.src", id.0)), "bpm {bpm}: the original is retained");
            }
            let clips = &e.session().track(t).unwrap().playlist().unwrap().clips;
            assert!(clips[0].end() <= clips[1].start + 2, "bpm {bpm}: the tempo move did not trim the wrong audio");

            let ids: Vec<ClipId> = alternates.iter().map(|a| a.0).collect();
            let r = e.execute("clip.remove_warp", &json!({"clips": ids})).unwrap();
            assert_eq!(r["restored"], alternates.len());
            for (id, _, length, source, offset) in &alternates {
                let c = e.session().find_clip(*id).unwrap().1;
                assert_eq!(c.source(), Some(*source));
                assert_eq!(c.length, *length);
                assert!(matches!(c.content, ClipContent::Audio { offset: off, .. } if off == *offset));
            }
        }
    }

    #[test]
    fn inactive_varispeed_playlist_changes_speed_for_slower_and_faster_tempos() {
        for bpm in [60.0, 240.0] {
            let (mut e, t, _) = engine_with_clips(Some("varispeed"));
            let alternates = add_inactive_alternate(&mut e, t);
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            e.execute("track.playlist_select", &json!({"track": t.0, "index": 1})).unwrap();

            for (id, start, length, source, offset) in &alternates {
                let c = e.session().find_clip(*id).unwrap().1;
                assert!((c.start - scaled(*start, bpm)).abs() <= 2, "bpm {bpm}: start {} from {start}", c.start);
                assert!((c.length - scaled(*length, bpm)).abs() <= 2, "bpm {bpm}: length {} from {length}", c.length);
                assert!((c.stretch - 120.0 / bpm).abs() < 1e-3, "bpm {bpm}: stretch {}", c.stretch);
                assert_eq!(c.source(), Some(*source), "bpm {bpm}: varispeed keeps its source");
                assert!(matches!(c.content, ClipContent::Audio { offset: off, .. } if off == *offset));
            }
            let clips = &e.session().track(t).unwrap().playlist().unwrap().clips;
            assert!(clips[0].end() <= clips[1].start + 2, "bpm {bpm}: the tempo move did not trim the wrong audio");
        }
    }

    fn scaled(v: Samples, bpm: f64) -> Samples {
        (v as f64 * 120.0 / bpm).round() as Samples
    }

    /// Copy the active playlist into an inactive alternate, with fresh clip ids. Returns
    /// (clip, start, length, source, offset) before the tempo change.
    fn add_inactive_alternate(e: &mut Engine, t: TrackId) -> Vec<(ClipId, Samples, Samples, SourceId, Samples)> {
        let mut clips = e.session().track(t).unwrap().clips().to_vec();
        let mut out = Vec::new();
        for c in &mut clips {
            c.id = e.session_mut().new_clip_id();
            c.name = format!("{} alternate", c.name);
            if let ClipContent::Audio { source, offset } = c.content {
                out.push((c.id, c.start, c.length, source, offset));
            }
        }
        if let Some(tr) = e.session_mut().track_mut(t) {
            tr.playlists.push(soundcraft_model::Playlist { name: "Alternate".into(), clips });
        }
        out
    }

    fn span(e: &Engine, id: ClipId) -> (Samples, Samples) {
        let c = e.session().find_clip(id).unwrap().1;
        (c.start, c.length)
    }

    /// Two back-to-back half-second clips (at 120 bpm: one bar) on a tick-timebase audio track.
    fn engine_with_clips(algorithm: Option<&str>) -> (Engine, TrackId, Vec<ClipId>) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tone: Vec<f32> = (0..SOURCE_LEN).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src: SourceId = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_model::FileFormat::Wav);
        let half = SOURCE_LEN as Samples / 2;
        let mut ids = Vec::new();
        for i in 0..2 {
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, soundcraft_model::Clip::audio(id, "tone", src, i * half, i * half, half));
            ids.push(id);
        }
        if let Some(tr) = s.track_mut(t) {
            tr.ticks_timebase = true;
            tr.elastic = algorithm.map(str::to_string);
        }
        (Engine::new(s), t, ids)
    }
}
