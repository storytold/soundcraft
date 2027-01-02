use super::*;
use soundcraft_model::{ChannelFormat, Source, SourceId, TrackKind};

fn session_with_clip() -> (Session, TrackId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.sources.push(Source {
        id: SourceId(500),
        name: "src".into(),
        path: "src.wav".into(),
        channels: 1,
        frames: 10_000,
        sample_rate: 48_000,
        format: soundcraft_model::FileFormat::Wav,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: false,
    });
    let id = s.new_clip_id();
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips.push(Clip::audio(id, "a", SourceId(500), 1000, 1000, 4000));
    }
    (s, t)
}

fn clips(s: &Session, t: TrackId) -> Vec<(Samples, Samples, Samples)> {
    s.track(t).unwrap().clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect()
}

#[test]
fn the_imported_whole_length_follows_a_copy_and_leaves_with_it() {
    let (mut s, t) = session_with_clip();
    let mut c = s.track(t).unwrap().clips()[0].clone();
    c.content = ClipContent::Audio { source: SourceId(500), offset: 0 };
    c.length = 9_999;
    remember_whole(&mut s, &c);
    let mut copy = c.clone();
    copy.id = crate::clip_effects::id_for_copy(&mut s, c.id);
    assert_eq!(whole_audio_length(&s, &copy, 10_000), 9_999);
    copy.stretch = 2.0;
    assert_eq!(whole_audio_length(&s, &copy, 10_000), 20_000);
    copy.stretch = 1.0;
    copy.content = ClipContent::Audio { source: SourceId(501), offset: 0 };
    assert_eq!(whole_audio_length(&s, &copy, 10_000), 10_000);

    let mut after = std::sync::Arc::new(s.clone());
    std::sync::Arc::make_mut(&mut after).track_mut(t).unwrap().playlist_mut().unwrap().clips.clear();
    crate::clip_effects::forget_gone(&s, &mut after);
    assert_eq!(whole_audio_length(&after, &c, 10_000), 10_000);
    assert_eq!(whole_audio_length(&s, &c, 10_000), 9_999);
}

/// Sessions at `to` Hz, each with a file of `frames` samples at `from` Hz that was converted for it, and `from`.
fn converted_files(frames: usize) -> impl Iterator<Item = (Session, SourceId, u32)> {
    [(44_100, 48_000), (48_000, 44_100), (96_000, 44_100), (22_050, 96_000)].into_iter().map(move |(from, to)| {
        let mut s = Session { sample_rate: SampleRate::new(to).unwrap(), ..Session::default() };
        let audio = craft_audio::AudioBuffer { sample_rate: from, channels: vec![vec![0.5; frames]] };
        let file = crate::io::add_source(&mut s, "a", audio, None, soundcraft_model::FileFormat::Wav);
        (s, file, from)
    })
}

/// The place in its file that the mixer reads for the sample `at` of the clip.
fn read_at(c: &Clip, at: Samples) -> f64 {
    let stretch = if (c.stretch - 1.0).abs() < 1e-9 { 1.0 } else { c.stretch };
    c.source_offset() as f64 + at as f64 / stretch
}

/// Clips that played their file to its end, at another sample rate now: each with the length of the file there, and with
/// the end that its times alone would give it. The last two have a stretch that counts as none, and only the last sample.
fn clips_to_the_end_of_their_files() -> Vec<(Clip, f64, Samples)> {
    let mut clips = Vec::new();
    for (all, (s, file, from)) in (30..50).flat_map(|all| converted_files(all).map(move |f| (all as Samples, f))) {
        let frames = s.source(file).unwrap().frames as f64;
        for (offset, stretch) in [(0, 1.0), (7, 1.0), (0, 0.5), (7, 1.5), (0, 1.1), (18, 2.2), (7, 1.0 + 5e-10), (all - 1, 20.0)] {
            for start in 0..100 {
                let mut c = Clip::audio(ClipId(1), "a", file, offset, start, ((all - offset) as f64 * stretch) as Samples);
                c.stretch = stretch;
                let end = at_rate(c.end(), from, s.sample_rate.hz());
                clip_at_rate(&mut c, from, &s);
                clips.push((c, frames, end));
            }
        }
    }
    clips
}

/// Its start and its end are rounded, and so is the length of the file.
#[test]
fn a_clip_at_another_sample_rate_plays_no_further_than_its_file() {
    for (c, frames, _) in clips_to_the_end_of_their_files() {
        let last = read_at(&c, c.length - 1);
        assert!(last < frames, "{last} of {frames}: {c:?}");
    }
}

#[test]
fn a_clip_at_another_sample_rate_gives_up_no_sample_that_its_file_has() {
    for (c, frames, end) in clips_to_the_end_of_their_files() {
        let next = read_at(&c, c.length);
        assert!(c.end() == end || next >= frames, "its next sample would be {next} of {frames}: {c:?}");
    }
}

/// In its own session, what it has past the end of the file is silence.
#[test]
fn a_clip_longer_than_its_file_keeps_its_length_at_another_sample_rate() {
    for (s, file, from) in converted_files(40) {
        let mut c = Clip::audio(ClipId(1), "a", file, 0, 0, 100);
        clip_at_rate(&mut c, from, &s);
        assert_eq!(c.length, at_rate(100, from, s.sample_rate.hz()));
    }
}

/// No clip gives up a sample where its file goes on.
#[test]
fn the_pieces_of_a_clip_still_touch_at_another_sample_rate() {
    for (s, file, from) in converted_files(100) {
        for (start, cut) in (0..100).flat_map(|start| (10..90).map(move |cut| (start, cut))) {
            let mut a = Clip::audio(ClipId(1), "a", file, 0, start, cut);
            let mut b = Clip::audio(ClipId(2), "b", file, cut, a.end(), 100 - cut);
            for c in [&mut a, &mut b] {
                clip_at_rate(c, from, &s);
            }
            assert_eq!(a.end(), b.start, "from {from} Hz to {} Hz, at {start} cut at {cut}", s.sample_rate.hz());
        }
    }
}

/// They are heard as the uncut clip is: no sample is left out or played twice at the cut.
#[test]
fn the_pieces_of_a_clip_go_on_in_its_file_at_another_sample_rate() {
    for (s, file, from) in converted_files(100) {
        for (start, cut) in (0..100).flat_map(|start| (10..90).map(move |cut| (start, cut))) {
            let mut a = Clip::audio(ClipId(1), "a", file, 3, start, cut);
            let mut b = Clip::audio(ClipId(2), "b", file, 3 + cut, a.end(), 97 - cut);
            for c in [&mut a, &mut b] {
                clip_at_rate(c, from, &s);
            }
            assert_eq!(a.source_offset() + a.length, b.source_offset(), "from {from} Hz to {} Hz, at {start} cut at {cut}", s.sample_rate.hz());
        }
    }
}

/// Clips shorter than a sample at the new rate, with a neighbour that touches them, can't all keep a sample of their own.
#[test]
fn clips_of_less_than_a_sample_do_not_overlap_their_neighbour_at_another_sample_rate() {
    let mut s = Session { sample_rate: SampleRate::new(48_000).unwrap(), ..Session::default() };
    let audio = craft_audio::AudioBuffer { sample_rate: 96_000, channels: vec![vec![0.5; 1_000]] };
    let file = crate::io::add_source(&mut s, "a", audio, None, soundcraft_model::FileFormat::Wav);
    for lengths in [vec![1, 1, 1, 1], vec![1, 5, 1, 7, 1, 1], vec![3, 1, 1, 1, 9], vec![1, 1]] {
        for first in 0..4 {
            let mut at = first;
            let mut all = Vec::new();
            for (i, length) in lengths.iter().enumerate() {
                all.push(Clip::audio(ClipId(i as u64 + 1), "a", file, at, at, *length));
                at += length;
            }
            drop_collapsed_at_rate(&mut all, 96_000, 48_000);
            all.iter_mut().for_each(|c| {
                clip_at_rate(c, 96_000, &s);
            });
            assert!(!all.is_empty());
            for pair in all.windows(2) {
                assert!(pair[0].end() <= pair[1].start, "{lengths:?} from {first}: {pair:?}");
            }
        }
    }
    // Clips that overlapped before, over a crossfade, stay.
    let mut over = vec![Clip::audio(ClipId(1), "a", file, 0, 10, 1), Clip::audio(ClipId(2), "b", file, 0, 10, 20)];
    drop_collapsed_at_rate(&mut over, 96_000, 48_000);
    assert_eq!(over.len(), 2);
    // Between sessions at one rate nothing is dropped.
    let mut same = vec![Clip::audio(ClipId(1), "a", file, 0, 1, 1), Clip::audio(ClipId(2), "b", file, 0, 2, 1)];
    drop_collapsed_at_rate(&mut same, 48_000, 48_000);
    assert_eq!(same.len(), 2);
}

/// Curves with a point on every sample, as one drawn at full zoom has, at another sample rate now: the two rates, and the
/// time of each point that is left, now and before.
fn dense_curves() -> impl Iterator<Item = (u32, u32, Vec<(Samples, Samples)>)> {
    [(96_000, 48_000), (192_000, 44_100), (48_000, 44_100), (44_100, 96_000)].into_iter().map(|(from, to)| {
        let mut curve = (0..1_000).map(|at| (at, at)).collect();
        curve_at_rate(&mut curve, |(at, _)| at, from, to);
        (from, to, curve)
    })
}

#[test]
fn no_point_of_a_curve_is_further_than_a_sample_from_its_place_at_another_sample_rate() {
    for (from, to, curve) in dense_curves() {
        for (at, before) in curve {
            let place = at_rate(before, from, to);
            assert!(at == place || at == place + 1, "from {from} Hz to {to} Hz: {before} is at {at} instead of {place}");
        }
    }
}

#[test]
fn each_point_of_a_curve_has_a_sample_of_its_own_at_another_sample_rate() {
    for (from, to, curve) in dense_curves() {
        assert!(curve.is_sorted_by(|a, b| a.0 < b.0), "from {from} Hz to {to} Hz: {curve:?}");
    }
}

/// Its value holds from there on.
#[test]
fn a_curve_ends_with_its_last_point_at_another_sample_rate() {
    for (from, to, curve) in dense_curves() {
        assert_eq!(curve.last().map(|(_, before)| *before), Some(999), "from {from} Hz to {to} Hz");
    }
}

#[test]
fn fades_and_sync_point_stay_within_a_clip_at_another_sample_rate() {
    for (s, file, from) in converted_files(41) {
        for start in 0..100 {
            let mut c = Clip::audio(ClipId(1), "a", file, 0, start, 41);
            (c.fade_in.len, c.fade_out.len, c.sync_point) = (41, 41, 41);
            clip_at_rate(&mut c, from, &s);
            let inside = [c.fade_in.len, c.fade_out.len, c.sync_point].iter().all(|at| *at <= c.length);
            assert!(inside, "from {from} Hz to {} Hz, at {start}: {c:?}", s.sample_rate.hz());
        }
    }
}

#[test]
fn env_lookup_reads_the_gain_line_as_the_clip_does() {
    let (mut s, t) = session_with_clip();
    let c = s.track_mut(t).and_then(|t| t.playlist_mut()).and_then(|p| p.clips.first_mut()).unwrap();
    let lines: [Vec<(Samples, f32)>; 4] = [
        Vec::new(),
        vec![(500, -6.0)],
        vec![(0, 3.0), (100, -6.0), (100, 6.0), (700, -12.0), (3999, 0.0)],
        // Not in time order: read the way the clip reads it.
        vec![(700, -12.0), (100, -6.0), (3999, 0.0)],
    ];
    for line in lines {
        c.gain_env = line;
        let env_at = env_lookup(c);
        for at in (-5..4010).step_by(7).chain([99, 100, 101, 700, 3999, 4000]) {
            assert_eq!(env_at(at), c.env_db_at(at), "at {at} on {:?}", c.gain_env);
        }
    }
}

#[test]
fn copy_range_resets_fades_at_cut_edges() {
    let (mut s, t) = session_with_clip();
    if let Some(c) = s.track_mut(t).and_then(|t| t.playlist_mut()).and_then(|p| p.clips.first_mut()) {
        c.fade_in = Fade { len: 100, shape: FadeShape::Linear, curvature: 0.0 };
        c.fade_out = Fade { len: 100, shape: FadeShape::Linear, curvature: 0.0 };
    }
    let fades = |r: Range| -> Vec<(Samples, Samples)> { copy_range(&s, t, r).iter().map(|c| (c.fade_in.len, c.fade_out.len)).collect() };
    assert_eq!(fades(Range::new(2000, 3000)), vec![(0, 0)]);
    assert_eq!(fades(Range::new(0, 3000)), vec![(100, 0)]);
    assert_eq!(fades(Range::new(2000, 6000)), vec![(0, 100)]);
    assert_eq!(fades(Range::new(0, 6000)), vec![(100, 100)]);
}

#[test]
fn separate_splits_and_heal_rejoins() {
    let (mut s, t) = session_with_clip();
    assert_eq!(separate_at(&mut s, t, 3000), 1);
    assert_eq!(clips(&s, t), vec![(1000, 2000, 1000), (3000, 2000, 3000)]);
    assert_eq!(separate_at(&mut s, t, 1000), 0);
    assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), 1);
    assert_eq!(clips(&s, t), vec![(1000, 4000, 1000)]);
}

#[test]
fn heal_rejoins_cut_separation() {
    let (mut s, t) = session_with_clip();
    clear_range(&mut s, t, Range::new(2000, 3000), false);
    assert_eq!(heal(&mut s, t, Range::new(1500, 3500)), 1);
    assert_eq!(clips(&s, t), vec![(1000, 4000, 1000)]);
    // A selection that does not span the whole gap leaves it alone.
    let (mut s, t) = session_with_clip();
    clear_range(&mut s, t, Range::new(2000, 3000), false);
    assert_eq!(heal(&mut s, t, Range::new(2500, 3500)), 0);
    // Shuffled pieces no longer line up with their source and stay apart.
    let (mut s, t) = session_with_clip();
    clear_range(&mut s, t, Range::new(2000, 3000), true);
    assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), 0);
    // Moved apart: the timeline gap no longer matches the source gap.
    let (mut s, t) = session_with_clip();
    clear_range(&mut s, t, Range::new(2000, 3000), false);
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips[1].start = 3500;
    }
    assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), 0);
    // Overlapping neighbours whose offsets line up are not a separation.
    let (mut s, t) = session_with_clip();
    assert_eq!(separate_at(&mut s, t, 3000), 1);
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips[1].start = 2500;
    }
    assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), 0);
    assert_eq!(clips(&s, t).len(), 2);
}

#[test]
fn heal_skips_clips_with_different_playback() {
    for tweak in [(|c: &mut Clip| c.muted = true) as fn(&mut Clip), |c: &mut Clip| c.stretch = 1.5] {
        let (mut s, t) = session_with_clip();
        separate_at(&mut s, t, 3000);
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            tweak(&mut pl.clips[1]);
        }
        assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), 0);
        assert_eq!(s.track(t).unwrap().clips().len(), 2);
    }
}

#[test]
fn heal_keeps_each_side_gain_envelope() {
    let cases: [(Vec<(Samples, f32)>, Vec<(Samples, f32)>); 5] = [
        (vec![(500, -3.0), (2500, -12.0)], vec![]),
        // The right side starts at the level of the last point the left side keeps.
        (vec![(500, 0.0), (2500, -12.0)], vec![]),
        (vec![], vec![(0, -6.0), (1000, 0.0)]),
        (vec![(0, 0.0), (1999, -20.0)], vec![(-100, 4.0), (300, -9.0)]),
        (vec![(500, -3.0), (2500, -12.0)], vec![(0, -9.75), (500, -12.0)]),
    ];
    for (left_env, right_env) in cases {
        let (mut s, t) = session_with_clip();
        separate_at(&mut s, t, 3000);
        let pl = s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap();
        pl.clips[0].gain_env = left_env;
        pl.clips[1].gain_env = right_env;
        let (l, r) = (pl.clips[0].clone(), pl.clips[1].clone());
        assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), 1);
        let healed = &s.track(t).unwrap().clips()[0];
        for rel in 0..4000 {
            let want = if rel < 2000 { l.gain_at(rel) } else { r.gain_at(rel - 2000) };
            assert!((healed.gain_at(rel) - want).abs() < 1e-4, "sample {rel}: {} != {want}", healed.gain_at(rel));
        }
    }
}

#[test]
fn heal_keeps_gain_envelopes_across_a_gap() {
    let (mut s, t) = session_with_clip();
    clear_range(&mut s, t, Range::new(2000, 3000), false);
    let pl = s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap();
    pl.clips[0].gain_env = vec![(0, 0.0), (999, -6.0)];
    pl.clips[1].gain_env = vec![(0, -12.0), (1999, -3.0)];
    let (l, r) = (pl.clips[0].clone(), pl.clips[1].clone());
    assert_eq!(heal(&mut s, t, Range::new(1500, 3500)), 1);
    let healed = &s.track(t).unwrap().clips()[0];
    assert_eq!(healed.length, 4000);
    for rel in (0..1000).chain(2000..4000) {
        let want = if rel < 1000 { l.gain_at(rel) } else { r.gain_at(rel - 2000) };
        assert!((healed.gain_at(rel) - want).abs() < 1e-4, "sample {rel}: {} != {want}", healed.gain_at(rel));
    }
}

#[test]
fn split_then_heal_rejoins_stretched_clip() {
    let (mut s, t) = session_with_clip();
    if let Some(c) = s.track_mut(t).and_then(|t| t.playlist_mut()).and_then(|p| p.clips.first_mut()) {
        c.stretch = 2.0;
    }
    assert_eq!(separate_at(&mut s, t, 3000), 1);
    assert_eq!(clips(&s, t), vec![(1000, 2000, 1000), (3000, 2000, 2000)]);
    assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), 1);
    assert_eq!(clips(&s, t), vec![(1000, 4000, 1000)]);
}

/// The clip menu offers Heal Separation only when `can_heal` says so; it must agree with `heal`.
#[test]
fn can_heal_agrees_with_heal() {
    let split = |s: &mut Session, t| {
        separate_at(s, t, 3000);
    };
    let cut = |s: &mut Session, t| {
        clear_range(s, t, Range::new(2000, 3000), false);
    };
    let other_file = |s: &mut Session, t| {
        separate_at(s, t, 3000);
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut())
            && let ClipContent::Audio { source, .. } = &mut pl.clips[1].content
        {
            *source = SourceId(501);
        }
    };
    let louder = |s: &mut Session, t| {
        separate_at(s, t, 3000);
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips[1].gain_db = 3.0;
        }
    };
    // Another file's clip starts exactly at the seam and comes before the right-hand piece in the playlist, though
    // its id is higher: Heal orders clips that start together by id, so it still joins the two pieces.
    let layered = |s: &mut Session, t| {
        separate_at(s, t, 3000);
        let id = s.new_clip_id();
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips.insert(1, Clip::audio(id, "over", SourceId(501), 0, 3000, 500));
        }
    };
    // A fade at the seam would be lost by joining, so Heal leaves the pieces apart.
    let faded = |s: &mut Session, t| {
        separate_at(s, t, 3000);
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips[1].fade_in.len = 100;
        }
    };
    let cases: [fn(&mut Session, TrackId); 6] = [split, cut, other_file, louder, layered, faded];
    for (i, setup) in cases.into_iter().enumerate() {
        for range in [Range::new(0, 10_000), heal_range(Range::point(3000)), heal_range(Range::point(2500)), Range::new(6000, 7000)] {
            let (mut s, t) = session_with_clip();
            setup(&mut s, t);
            let predicted = can_heal(&s, &[t], range);
            assert_eq!(predicted, heal(&mut s, t, range) > 0, "case {i}, range {range:?}");
        }
    }
    // The check must not be vacuous: a split heals at its seam, another file or a faded seam never does.
    let (mut s, t) = session_with_clip();
    split(&mut s, t);
    assert!(can_heal(&s, &[t], heal_range(Range::point(3000))));
    let (mut s, t) = session_with_clip();
    other_file(&mut s, t);
    assert!(!can_heal(&s, &[t], Range::new(0, 10_000)));
    let (mut s, t) = session_with_clip();
    faded(&mut s, t);
    assert!(!can_heal(&s, &[t], Range::new(0, 10_000)));
}

#[test]
fn clear_slip_and_shuffle() {
    let (mut s, t) = session_with_clip();
    let removed = clear_range(&mut s, t, Range::new(2000, 3000), false);
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].start, 0);
    assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (3000, 2000, 3000)]);
    let (mut s, t) = session_with_clip();
    clear_range(&mut s, t, Range::new(2000, 3000), true);
    assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (2000, 2000, 3000)]);
}

#[test]
fn remove_clips_closes_each_gap_in_shuffle_only() {
    let split = |shuffle| {
        let (mut s, t) = session_with_clip();
        separate_at(&mut s, t, 2000);
        separate_at(&mut s, t, 3000);
        separate_at(&mut s, t, 4000);
        let ids: Vec<ClipId> = s.track(t).unwrap().clips().iter().map(|c| c.id).collect();
        // The first and third pieces: [1000, 2000) and [3000, 4000).
        assert_eq!(remove_clips(&mut s, &[ids[0], ids[2]], shuffle), 2);
        clips(&s, t)
    };
    assert_eq!(split(false), vec![(2000, 1000, 2000), (4000, 1000, 4000)]);
    assert_eq!(split(true), vec![(1000, 1000, 2000), (2000, 1000, 4000)]);
}

#[test]
fn remove_clips_in_shuffle_keeps_crossfade_partners_apart() {
    // `(start, end)` of each clip; the second one goes.
    let remove_second = |spans: &[(Samples, Samples)]| {
        let (mut s, t) = session_with_clip();
        let ids: Vec<ClipId> = spans.iter().map(|_| s.new_clip_id()).collect();
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips = ids.iter().zip(spans).map(|(id, (a, b))| Clip::audio(*id, "c", SourceId(500), *a, *a, b - a)).collect();
        }
        assert_eq!(remove_clips(&mut s, &[ids[1]], true), 1);
        clips(&s, t).into_iter().map(|(start, len, _)| (start, start + len)).collect::<Vec<_>>()
    };
    // Crossfaded with the clip before: the hole starts where that one ends.
    assert_eq!(remove_second(&[(0, 1050), (950, 2000), (2000, 3000)]), vec![(0, 1050), (1050, 2050)]);
    // Crossfaded with the clip after: the hole ends where that one starts.
    assert_eq!(remove_second(&[(0, 1000), (1000, 2050), (1950, 3000), (4000, 5000)]), vec![(0, 1000), (1000, 2050), (3050, 4050)]);
}

#[test]
fn copy_paste_overwrites() {
    let (mut s, t) = session_with_clip();
    let copied = copy_range(&s, t, Range::new(1500, 2500));
    assert_eq!(copied.len(), 1);
    assert_eq!((copied[0].start, copied[0].length, copied[0].source_offset()), (0, 1000, 1500));
    paste(&mut s, t, 4000, &copied, 1000, false).unwrap();
    assert_eq!(clips(&s, t), vec![(1000, 3000, 1000), (4000, 1000, 1500)]);
}

#[test]
fn paste_shuffle_ripples() {
    let (mut s, t) = session_with_clip();
    let copied = copy_range(&s, t, Range::new(1000, 2000));
    paste(&mut s, t, 1000, &copied, 1000, true).unwrap();
    assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (2000, 4000, 1000)]);
}

#[test]
fn insert_silence_and_trim() {
    let (mut s, t) = session_with_clip();
    insert_silence(&mut s, t, Range::new(2000, 2500));
    assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (2500, 3000, 2000)]);
    let (mut s, t) = session_with_clip();
    trim_to(&mut s, t, Range::new(1500, 2000), false);
    assert_eq!(clips(&s, t), vec![(1500, 500, 1500)]);
}

#[test]
fn fades_and_crossfades() {
    let (mut s, t) = session_with_clip();
    assert_eq!(create_fades(&mut s, t, Range::new(500, 1500), FadeShape::Linear).made, 1);
    assert_eq!(s.track(t).unwrap().clips()[0].fade_in.len, 500);
    let (mut s, t) = session_with_clip();
    separate_at(&mut s, t, 3000);
    assert_eq!(create_fades(&mut s, t, Range::new(2900, 3100), FadeShape::EqualPower).made, 1);
    let c = s.track(t).unwrap().clips();
    assert_eq!(c[0].end(), 3100);
    assert_eq!(c[1].start, 2900);
    assert_eq!(c[0].fade_out.len, 200);
    assert_eq!(c[1].fade_in.len, 200);
    delete_fades(&mut s, t, Range::new(2900, 3100));
    let c = s.track(t).unwrap().clips();
    assert_eq!((c[0].end(), c[1].start), (3000, 3000));
}

fn three_clips() -> (Session, TrackId, [ClipId; 3]) {
    let (mut s, t) = session_with_clip();
    let ids = [s.new_clip_id(), s.new_clip_id(), s.new_clip_id()];
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips = vec![
            Clip::audio(ids[0], "a", SourceId(500), 0, 0, 1000),
            Clip::audio(ids[1], "b", SourceId(500), 1000, 1000, 2000),
            Clip::audio(ids[2], "c", SourceId(500), 3000, 5000, 1000),
        ];
    }
    (s, t, ids)
}

#[test]
fn shuffle_moves_reorder_clips_and_keep_the_silence() {
    let (mut s, t, [_, b, _]) = three_clips();
    assert_eq!(shuffle_clips(&mut s, &[b], -900, &[]), Ok((1, 0)));
    assert_eq!(clips(&s, t), vec![(0, 2000, 1000), (2000, 1000, 0), (5000, 1000, 3000)]);
    let (mut s, t, [a, ..]) = three_clips();
    assert_eq!(shuffle_slot(&s, t, 900, &[a]), 0);
    assert_eq!(shuffle_slot(&s, t, 1100, &[a]), 2000);
    shuffle_clips(&mut s, &[a], 2500, &[]).unwrap();
    assert_eq!(clips(&s, t), vec![(0, 2000, 1000), (2000, 1000, 0), (5000, 1000, 3000)]);
}

#[test]
fn shuffle_groups_keep_destination_order_and_the_earliest_movable_start() {
    let (mut s, first, [locked, b, c]) = three_clips();
    s.find_clip_mut(locked).unwrap().time_locked = true;
    let home = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let later = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let destination = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let add = |s: &mut Session, track, start| {
        let id = s.new_clip_id();
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "clip", SourceId(500), 0, start, 100));
        id
    };
    let ids = [locked, b, c, add(&mut s, home, 250), add(&mut s, later, 500)];
    let mappings = [(first, destination), (first, home), (later, destination)];
    assert_eq!(shuffle_groups(&s, &ids, &mappings), vec![(destination, 500), (home, 250)]);
}

#[test]
fn shuffling_onto_an_empty_track_starts_it_at_zero() {
    let (mut s, t, [_, _, c]) = three_clips();
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    shuffle_clips(&mut s, &[c], 40_000, &[(t, other)]).unwrap();
    assert_eq!(clips(&s, other), vec![(0, 1000, 3000)]);
    assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 2000, 1000)]);
}

#[test]
fn shuffle_trims_move_later_clips_and_slip_trims_stop_at_neighbours() {
    let (mut s, t, [a, b, c]) = three_clips();
    trim_clip(&mut s, b, None, Some(2500), true);
    trim_clip(&mut s, b, Some(1500), None, true);
    assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 1000, 1500), (4000, 1000, 3000)]);
    let (mut s, t, _) = three_clips();
    trim_clip(&mut s, a, None, Some(2500), false);
    trim_clip(&mut s, c, Some(2000), None, false);
    assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 2000, 1000), (3000, 3000, 1000)]);
    trim_clip(&mut s, c, None, Some(99_999), false);
    assert_eq!(clips(&s, t)[2], (3000, 9000, 1000));
}

#[test]
fn shuffle_leaves_locked_clips_and_what_follows_them_in_place() {
    let (mut s, t, [a, b, c]) = three_clips();
    s.find_clip_mut(c).unwrap().time_locked = true;
    clear_range(&mut s, t, Range::new(1000, 3000), true);
    assert_eq!(clips(&s, t), vec![(0, 1000, 0), (5000, 1000, 3000)]);
    let (mut s, t, [a2, ..]) = three_clips();
    s.find_clip_mut(c).unwrap().edit_locked = true;
    assert_eq!(shuffle_room(&s, t, 0), 2000);
    assert_eq!(make_room(&mut s, t, 0, 2500), Err(NO_ROOM));
    assert_eq!(make_room(&mut s, t, 0, 2000), Ok(()));
    assert_eq!(clips(&s, t), vec![(2000, 1000, 0), (3000, 2000, 1000), (5000, 1000, 3000)]);
    assert_eq!(shuffle_clips(&mut s, &[a2], 2500, &[]), Ok((1, 0)));
    assert_eq!(clips(&s, t)[2], (5000, 1000, 3000));
    let (mut s, t, _) = three_clips();
    s.find_clip_mut(c).unwrap().time_locked = true;
    trim_clip(&mut s, b, None, Some(9000), true);
    assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 4000, 1000), (5000, 1000, 3000)]);
    assert_eq!(shuffle_slot(&s, t, 4000, &[a]), 4000);
}

#[test]
fn multi_track_moves_keep_the_tracks_apart() {
    let (mut s, t1, [a, ..]) = three_clips();
    let t2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let t3 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let m = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let d = s.new_clip_id();
    s.track_mut(t2).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(d, "d", SourceId(500), 0, 0, 500));
    let dest = destinations(&s, &[a, d], t1, t2);
    assert_eq!(dest, Some(vec![(t1, t2), (t2, t3)]));
    assert_eq!(destinations(&s, &[a, d], t1, m), None);
    assert_eq!(destinations(&s, &[a], t1, m), None);
    assert_eq!(move_clips(&mut s, &[a, d], 0, &dest.unwrap()), 2);
    assert_eq!(clips(&s, t2), vec![(0, 1000, 0)]);
    assert_eq!(clips(&s, t3), vec![(0, 500, 0)]);
}

#[test]
fn grid_moves_snap_the_clip_start_or_keep_its_offset() {
    let (s, t) = session_with_clip();
    let step = s.edit.grid.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
    let c = s.track(t).unwrap().clips()[0].clone();
    assert_eq!(c.start + grid_delta(&s, &c, step + 200, false, &[c.id]), step);
    assert_eq!(c.start + grid_delta(&s, &c, step + 200, true, &[c.id]), step + 1000);
    assert_eq!(grid_delta(&s, &c, step / 3, true, &[c.id]), 0);
}

#[test]
fn moves_overwrite_and_respect_locks() {
    let (mut s, t) = session_with_clip();
    let id = s.track(t).unwrap().clips()[0].id;
    assert_eq!(move_clips(&mut s, &[id], 500, &[]), 1);
    assert_eq!(clips(&s, t), vec![(1500, 4000, 1000)]);
    s.find_clip_mut(id).unwrap().time_locked = true;
    assert_eq!(move_clips(&mut s, &[id], 500, &[]), 0);
}

#[test]
fn delete_fades_keeps_playlist_sorted_when_a_clip_overlaps_several() {
    let (mut s, t) = session_with_clip();
    let pl = s.track_mut(t).and_then(|t| t.playlist_mut()).expect("track has a playlist");
    pl.clips.clear();
    pl.clips.push(Clip::audio(ClipId(901), "a", SourceId(500), 0, 0, 1000));
    pl.clips.push(Clip::audio(ClipId(902), "b", SourceId(500), 100, 100, 100));
    pl.clips.push(Clip::audio(ClipId(903), "c", SourceId(500), 150, 150, 750));
    delete_fades(&mut s, t, Range::new(0, 10_000));
    let got = clips(&s, t);
    assert!(got.windows(2).all(|w| w[0].0 <= w[1].0), "playlist not sorted: {got:?}");
    assert!(got.iter().all(|c| c.1 > 0), "empty clip: {got:?}");
}

#[test]
fn delete_fades_leaves_unrelated_overlaps_alone() {
    let (mut s, t) = session_with_clip();
    let ids: Vec<ClipId> = (0..4).map(|_| s.new_clip_id()).collect();
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips.clear();
        for (id, start, len) in [(ids[0], 0, 1100), (ids[1], 1000, 1000), (ids[2], 5000, 1100), (ids[3], 6000, 1000)] {
            let mut c = Clip::audio(id, "c", SourceId(500), start, start, len);
            c.fade_in = Fade { len: 100, shape: FadeShape::Linear, curvature: 0.0 };
            c.fade_out = Fade { len: 100, shape: FadeShape::Linear, curvature: 0.0 };
            pl.clips.push(c);
        }
    }
    assert_eq!(delete_fades(&mut s, t, Range::new(900, 1200)), 2);
    assert_eq!(clips(&s, t), vec![(0, 1050, 0), (1050, 950, 1050), (5000, 1100, 5000), (6000, 1000, 6000)]);
    let c = s.track(t).unwrap().clips();
    assert_eq!((c[1].fade_in.len, c[2].fade_out.len, c[3].fade_in.len), (0, 100, 100));
}

#[test]
fn paste_keeps_crossfade_overlap() {
    let (mut s, t) = session_with_clip();
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
        pl.clips.clear();
        let mut ca = Clip::audio(a, "a", SourceId(500), 0, 1000, 2000);
        ca.fade_out = Fade { len: 500, shape: FadeShape::Linear, curvature: 0.0 };
        let mut cb = Clip::audio(b, "b", SourceId(500), 0, 2500, 2500);
        cb.fade_in = Fade { len: 500, shape: FadeShape::Linear, curvature: 0.0 };
        pl.clips.push(ca);
        pl.clips.push(cb);
        pl.sort();
    }
    let copied = copy_range(&s, t, Range::new(0, 6000));
    paste(&mut s, t, 20_000, &copied, 6000, false).unwrap();
    let pasted: Vec<_> =
        s.track(t).unwrap().clips().iter().filter(|c| c.start >= 20_000).map(|c| (c.start, c.length, c.fade_out.len, c.fade_in.len)).collect();
    assert_eq!(pasted, vec![(21_000, 2000, 500, 0), (22_500, 2500, 0, 500)]);
}

#[test]
fn trim_clip_bounds_stretched_clip_to_its_file() {
    for (stretch, length, want) in [(0.5, 5000, 5000), (2.0, 1000, 20_000)] {
        let (mut s, t) = session_with_clip();
        let id = {
            let c = s.track_mut(t).and_then(|t| t.playlist_mut()).and_then(|p| p.clips.first_mut()).unwrap();
            c.stretch = stretch;
            c.start = 0;
            c.length = length;
            if let ClipContent::Audio { offset, .. } = &mut c.content {
                *offset = 0;
            }
            c.id
        };
        let c = trim_clip(&mut s, id, None, Some(99_999), false).unwrap();
        assert_eq!(c.end(), want, "stretch {stretch}");
    }
}

#[test]
fn trim_clip_start_bound_scales_the_offset_by_stretch() {
    let (mut s, t) = session_with_clip();
    let id = {
        let c = s.track_mut(t).and_then(|t| t.playlist_mut()).and_then(|p| p.clips.first_mut()).unwrap();
        c.stretch = 2.0;
        c.start = 10_000;
        c.length = 1000;
        if let ClipContent::Audio { offset, .. } = &mut c.content {
            *offset = 1000;
        }
        c.id
    };
    let c = trim_clip(&mut s, id, Some(0), None, false).unwrap();
    assert_eq!(c.start, 8000);
}

#[test]
fn trimmed_clip_stops_where_trim_clip_does_and_changes_nothing() {
    // The clip plays file samples 1000..5000 at 1000..5000, so the file spans 0..10_000 on the timeline.
    let (mut s, t) = session_with_clip();
    let a = s.track(t).unwrap().clips()[0].id;
    let b = s.new_clip_id();
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(b, "b", SourceId(500), 0, 8000, 1000));
    // The preview has the expected edges, leaves the session alone, and is what the trim stores.
    let check = |s: &Session, start: Option<Samples>, end: Option<Samples>, want: (Samples, Samples, Samples)| {
        let before = s.clone();
        let preview = trimmed_clip(s, a, start, end, false).unwrap();
        assert_eq!((preview.start, preview.end(), preview.source_offset()), want, "{start:?}..{end:?}");
        assert_eq!(s, &before, "a preview changes nothing");
        let mut applied = before;
        trim_clip(&mut applied, a, start, end, false);
        assert_eq!(applied.find_clip(a).map(|(_, c)| c), Some(&preview), "the session holds what the preview showed");
    };
    // Past the neighbour at 8000, and before the file's first sample.
    check(&s, None, Some(99_999), (1000, 8000, 1000));
    check(&s, Some(-99_999), None, (0, 5000, 0));
    // Inside the file and clear of neighbours, the edge lands where it was dragged.
    check(&s, Some(1500), Some(4500), (1500, 4500, 1500));
    // Past the file's end once the neighbour is gone.
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.retain(|c| c.id == a);
    check(&s, None, Some(99_999), (1000, 10_000, 1000));
    // An edit-locked clip has no preview, as it cannot be trimmed.
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips[0].edit_locked = true;
    assert_eq!(trimmed_clip(&s, a, None, Some(4000), false), None);
}

#[test]
fn trimmed_clip_scales_a_stretched_clips_offset() {
    let (mut s, t) = session_with_clip();
    let id = {
        let c = s.track_mut(t).and_then(|t| t.playlist_mut()).and_then(|p| p.clips.first_mut()).unwrap();
        c.stretch = 2.0;
        c.start = 10_000;
        c.length = 1000;
        if let ClipContent::Audio { offset, .. } = &mut c.content {
            *offset = 1000;
        }
        c.id
    };
    // 1000 file samples before the clip span 2000 timeline samples at half speed.
    let c = trimmed_clip(&s, id, Some(0), None, false).unwrap();
    assert_eq!((c.start, c.source_offset()), (8000, 0));
}
#[test]
fn only_a_note_that_can_be_heard_ends_a_ringing_one() {
    let length_before = |at: i64, other: u64, muted: bool| {
        let note = |start, length| soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length };
        let mut notes = [
            ClipNote { note: note(0, 3840), clip: ClipId(1), clip_end: 960, muted: false },
            ClipNote { note: note(at, 240), clip: ClipId(other), clip_end: 2880, muted },
        ];
        end_overlong_notes(&mut notes);
        notes[0].note.length
    };
    assert_eq!(length_before(1920, 2, false), 1920);
    assert_eq!(length_before(1920, 2, true), 3840);
    assert_eq!(length_before(1920, 1, false), 3840, "in one clip they overlap");
    assert_eq!(length_before(480, 1, false), 720, "one its own clip plays takes it over: both end together");
    assert_eq!(length_before(0, 2, false), 240, "of two that start together, the later clip's goes on to its own end");
}

/// Shuffle's other moves that open room before a locked clip (a move in from past the lock, a
/// longer trim) never push the gap's automation into the locked clip either.
#[test]
fn shuffle_room_keeps_gap_points_out_of_a_locked_clip() {
    let setup = || {
        let (mut s, t, [_, b, c]) = three_clips();
        s.edit.automation_follows_edit = true;
        s.find_clip_mut(c).unwrap().time_locked = true;
        let d = s.new_clip_id();
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(d, "d", SourceId(500), 0, 7000, 500));
        for (at, v) in [(4600, 0.2), (5000, 0.9), (5500, 0.9)] {
            s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, v);
        }
        (s, t, b, d)
    };
    let points = |s: &Session, t: TrackId| s.track(t).unwrap().automation[0].points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>();
    let (mut s, t, _, d) = setup();
    assert_eq!(shuffle_clips(&mut s, &[d], -4000, &[]), Ok((1, 0)));
    assert_eq!(clips(&s, t)[2..], [(3000, 500, 0), (5000, 1000, 3000)]);
    // The point before the lock keeps the level before the room that was made.
    assert_eq!(points(&s, t), [(2999, 0.2), (5000, 0.9), (5500, 0.9)], "a move in from past the lock");
    let (mut s, t, b, _) = setup();
    trim_clip(&mut s, b, None, Some(3500), true);
    // The trim keeps the level the gap had up to the lock, so points may be added before the lock, but none lands in it.
    let (gap, locked): (Vec<_>, Vec<_>) = points(&s, t).into_iter().partition(|p| p.0 < 5000);
    assert_eq!(locked, [(5000, 0.9), (5500, 0.9)], "a longer trim");
    assert!(gap.iter().all(|p| p.0 < 5000 && p.1 == 0.2), "{gap:?}");
}

/// A locked clip inside the clip being trimmed isn't in the way of its end: the trim leaves the
/// trimmed clip's own points alone.
#[test]
fn shuffle_trim_past_a_locked_clip_inside_keeps_its_points() {
    let (mut s, t, [_, b, _]) = three_clips();
    s.edit.automation_follows_edit = true;
    let l = s.new_clip_id();
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(l, "l", SourceId(500), 0, 1500, 300));
    s.find_clip_mut(l).unwrap().time_locked = true;
    for (at, v) in [(1200, 0.3), (4000, 0.5)] {
        s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, v);
    }
    trim_clip(&mut s, b, None, Some(3500), true);
    let points: Vec<_> = s.track(t).unwrap().automation[0].points.iter().map(|p| (p.at, p.value)).collect();
    assert_eq!(points[0], (1200, 0.3));
}

/// Clip b (1000..3000) of [`three_clips`] with its second half turned down, and a point 500 into clip c (3000..4000).
fn turned_down_b() -> (Session, TrackId, ClipId) {
    let (mut s, t, [_, b, _]) = three_clips();
    s.edit.automation_follows_edit = true;
    let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
    for (at, db) in [(1000, 0.0), (1999, 0.0), (2000, -20.0), (2999, -20.0), (3000, 0.0), (3500, -6.0)] {
        lane.set_point(at, db);
    }
    (s, t, b)
}

fn volume(s: &Session, t: TrackId) -> Vec<(Samples, f32)> {
    s.track(t).unwrap().lane(&AutoParam::Volume).unwrap().points.iter().map(|p| (p.at, p.value)).collect()
}

/// In Shuffle a start trim slides the rest of the clip's audio back to the clip's start, and the later clips with it.
/// With Automation Follows Edit the curve goes with that audio, as for a Shuffle cut of the trimmed head.
#[test]
fn shuffle_start_trim_moves_the_automation_with_the_audio() {
    let (mut s, t, b) = turned_down_b();
    let before = volume(&s, t);
    let mut cut = s.clone();
    remove_range(&mut cut, t, Range::new(1000, 1500), true, false);
    trim_clip(&mut s, b, Some(1500), None, true);
    let c = s.find_clip(b).unwrap().1.clone();
    assert_eq!((c.start, c.end(), c.source_offset()), (1000, 2500, 1500), "Shuffle keeps the clip's start");
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert!(lane.value_at(1700, 0.0) < -10.0, "file sample 2200 of b, now at 1700, was turned down: {:?}", lane.points);
    assert!(lane.points.iter().any(|p| p.at == c.end() - 1 && p.value < -10.0), "the curve at b's end stays: {:?}", lane.points);
    assert!(lane.points.iter().any(|p| p.at == 3000 && p.value < -3.0), "clip c's point is still 500 into it: {:?}", lane.points);
    // A cut keeps a point at each edge of what goes; the trim only where the level would change otherwise.
    let level = |s: &Session, at| s.track(t).unwrap().lane(&AutoParam::Volume).unwrap().value_at(at, 0.0);
    for at in (0..4_000).step_by(10).chain([1499, 2499]) {
        assert_eq!(level(&s, at), level(&cut, at), "the same as a Shuffle cut of the trimmed head, at {at}");
    }

    // Extending the start back out puts the curve back under the audio it was on.
    trim_clip(&mut s, b, Some(500), None, true);
    assert_eq!(s.find_clip(b).unwrap().1.range(), Range::new(1000, 3000));
    let tail = |v: Vec<(Samples, f32)>| v.into_iter().filter(|p| p.0 >= 1500).collect::<Vec<_>>();
    assert_eq!(tail(volume(&s, t)), tail(before));
}

#[test]
fn shuffle_start_trim_leaves_the_automation_without_automation_follows_edit() {
    let (mut s, t, b) = turned_down_b();
    s.edit.automation_follows_edit = false;
    let before = volume(&s, t);
    trim_clip(&mut s, b, Some(1500), None, true);
    assert_eq!(volume(&s, t), before);
}

/// A Shuffle trim of both edges at once, with clip c locked at 5000: each point moves by where it was before the trim.
/// Before the clip it stays, under the kept audio it moves with that audio, under trimmed audio it goes, after the clip
/// it moves with the later clips, and from the locked clip on it stays.
#[test]
fn shuffle_trim_of_both_edges_moves_each_point_by_where_it_was() {
    let lock_c = |s: &mut Session, c: ClipId| {
        let c = s.find_clip_mut(c).unwrap();
        c.start = 5000;
        c.time_locked = true;
    };
    // The head comes back out 500 and the end goes in 500: the clip keeps its length and nothing after it moves.
    let (mut s, t, [_, b, c]) = three_clips();
    lock_c(&mut s, c);
    s.edit.automation_follows_edit = true;
    let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
    for at in [200, 1200, 2700, 3200, 4700, 5000, 5500] {
        lane.set_point(at, -(at as f32) / 1000.0);
    }
    trim_clip(&mut s, b, Some(500), Some(3000), true);
    assert_eq!(s.find_clip(b).unwrap().1.range(), Range::new(1000, 3000));
    let at = |s: &Session| volume(s, t).into_iter().map(|p| p.0).collect::<Vec<_>>();
    // The curve slopes, so 999, 1000 and 1500 get a point to keep what is heard at the clip's start, 2999 at its new end
    // and 3000 where the material after it starts.
    assert_eq!(at(&s), [200, 999, 1000, 1500, 1700, 2999, 3000, 3200, 4700, 5000, 5500], "the point at 2700 was under the trimmed end");
    assert!(volume(&s, t).iter().any(|&(at, v)| at == 3200 && v == -3.2), "the point after the clip stays: {:?}", volume(&s, t));

    // The head goes in 500 and the end comes out 400 (the end is given where the trimmed clip now plays it): the later
    // material, with clip a now at 3500, moves back 100.
    let (mut s, t, [a, b, c]) = three_clips();
    lock_c(&mut s, c);
    s.find_clip_mut(a).unwrap().start = 3500;
    s.edit.automation_follows_edit = true;
    let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
    for at in [200, 1200, 2000, 3200, 4950, 5000, 5500] {
        lane.set_point(at, 0.0);
    }
    trim_clip(&mut s, b, Some(1500), Some(2900), true);
    assert_eq!(s.find_clip(b).unwrap().1.range(), Range::new(1000, 2900));
    assert_eq!(at(&s), [200, 1500, 3100, 4850, 5000, 5500], "the point at 1200 was under the trimmed head");
}

/// A Shuffle trim of both edges with nothing after the clip to move: the audio from the trimmed end is gone, so its
/// points go too, though the ripple has nothing to move.
#[test]
fn shuffle_trim_of_both_edges_clears_the_trimmed_end_with_no_later_clips() {
    let (mut s, t, [_, b, _]) = three_clips();
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.retain(|x| x.id == b);
    s.edit.automation_follows_edit = true;
    let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
    for at in [1200, 2200] {
        lane.set_point(at, -6.0);
    }
    trim_clip(&mut s, b, Some(500), Some(2500), true);
    assert_eq!(s.find_clip(b).unwrap().1.range(), Range::new(1000, 2500));
    let at = volume(&s, t).into_iter().map(|p| p.0).filter(|&at| at >= 1500).collect::<Vec<_>>();
    assert_eq!(at, [1700], "file sample 2200 of b was trimmed off the end, so its point goes");
}

/// Turns clip b (1000..3000) down to -20 dB, which puts a point on either side of both its edges.
fn level_b(s: &mut Session, t: TrackId, points: &[(Samples, f32)]) {
    s.edit.automation_follows_edit = true;
    let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
    for &(at, db) in points {
        lane.set_point(at, db);
    }
}

const B_DOWN: [(Samples, f32); 4] = [(999, 0.0), (1000, -20.0), (2999, -20.0), (3000, 0.0)];

#[test]
fn shuffle_start_trim_keeps_the_level_of_the_clip() {
    let (mut s, t, [_, b, _]) = three_clips();
    level_b(&mut s, t, &B_DOWN);
    trim_clip(&mut s, b, Some(1500), None, true);
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert_eq!([999, 1000, 1700, 2499, 2500].map(|at| lane.value_at(at, 0.0)), [0.0, -20.0, -20.0, -20.0, 0.0]);

    // Pulled back out, the clip keeps its level and what is before it keeps its own.
    trim_clip(&mut s, b, Some(500), None, true);
    assert_eq!(s.find_clip(b).unwrap().1.range(), Range::new(1000, 3000));
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert_eq!([999, 1000, 1500, 2999, 3000].map(|at| lane.value_at(at, 0.0)), [0.0, -20.0, -20.0, -20.0, 0.0]);
}

/// When the clip's level is set by the last point on the lane, in the trimmed head, it holds after the trim.
#[test]
fn shuffle_start_trim_keeps_a_level_set_by_the_last_point() {
    let (mut s, t, [_, b, _]) = three_clips();
    level_b(&mut s, t, &[(999, 0.0), (1000, -20.0)]);
    trim_clip(&mut s, b, Some(1500), None, true);
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert_eq!([999, 1000, 2499, 4000].map(|at| lane.value_at(at, 0.0)), [0.0, -20.0, -20.0, -20.0]);
}

/// Points go in only where the level would change otherwise: an empty lane stays empty, and a steady one gets none.
#[test]
fn shuffle_start_trim_adds_no_points_where_the_level_holds() {
    let (mut s, t, [_, b, _]) = three_clips();
    s.edit.automation_follows_edit = true;
    s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
    trim_clip(&mut s, b, Some(1500), None, true);
    assert_eq!(volume(&s, t), []);

    let (mut s, t, [_, b, _]) = three_clips();
    level_b(&mut s, t, &[(200, -6.0), (4000, -6.0)]);
    trim_clip(&mut s, b, Some(1500), None, true);
    assert_eq!(volume(&s, t), [(200, -6.0), (3500, -6.0)]);
}

/// With clip a moved to 3500 and clip c locked at 5000, the level of b still holds, and the points from the lock on stay.
#[test]
fn shuffle_start_trim_keeps_the_level_before_a_locked_clip() {
    let (mut s, t, [a, b, c]) = three_clips();
    s.find_clip_mut(a).unwrap().start = 3500;
    let lock = s.find_clip_mut(c).unwrap();
    lock.start = 5000;
    lock.time_locked = true;
    level_b(&mut s, t, &[B_DOWN.as_slice(), &[(5000, -3.0), (5500, -9.0)]].concat());
    trim_clip(&mut s, b, Some(1500), None, true);
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert_eq!([999, 1000, 2499, 2500].map(|at| lane.value_at(at, 0.0)), [0.0, -20.0, -20.0, 0.0]);
    let after = volume(&s, t).into_iter().filter(|p| p.0 >= 5000).collect::<Vec<_>>();
    assert_eq!(after, [(5000, -3.0), (5500, -9.0)]);
}

/// Trimmed in, what is left of the clip keeps its level up to the new end (#4267). Pulled back out, the new audio has
/// the level at the clip's end. What comes after keeps its own both times.
#[test]
fn shuffle_end_trim_keeps_the_level_of_the_clip() {
    let (mut s, t, [_, b, _]) = three_clips();
    level_b(&mut s, t, &B_DOWN);
    trim_clip(&mut s, b, None, Some(2000), true);
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert_eq!([999, 1000, 1200, 1999, 2000].map(|at| lane.value_at(at, 0.0)), [0.0, -20.0, -20.0, -20.0, 0.0]);

    trim_clip(&mut s, b, None, Some(3500), true);
    assert_eq!(s.find_clip(b).unwrap().1.range(), Range::new(1000, 3500));
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert_eq!([999, 1000, 1999, 2700, 3499, 3500].map(|at| lane.value_at(at, 0.0)), [0.0, -20.0, -20.0, -20.0, -20.0, 0.0]);
}

/// Like a start trim, an end trim puts points in only where the level would change otherwise.
#[test]
fn shuffle_end_trim_adds_no_points_where_the_level_holds() {
    for end in [2000, 3500] {
        let (mut s, t, [_, b, _]) = three_clips();
        level_b(&mut s, t, &[(200, -6.0), (4000, -6.0)]);
        trim_clip(&mut s, b, None, Some(end), true);
        assert_eq!(volume(&s, t), [(200, -6.0), (end + 1000, -6.0)]);
    }
}

#[test]
fn shuffle_end_trim_out_leaves_a_locked_clip_at_its_level() {
    let (mut s, t, [_, b, c]) = three_clips();
    s.find_clip_mut(c).unwrap().time_locked = true;
    // The point at 4800, in the gap before the locked clip, would land on that clip's own at 5300.
    level_b(&mut s, t, &[(2000, -6.0), (3200, -9.0), (4800, -12.0), (5300, -3.0)]);
    let before = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap().clone();
    trim_clip(&mut s, b, None, Some(3500), true);
    assert_eq!((s.find_clip(b).unwrap().1.range(), s.find_clip(c).unwrap().1.start), (Range::new(1000, 3500), 5000));
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    for at in (0..3000).chain(5000..6000) {
        assert!((lane.value_at(at, 0.0) - before.value_at(at, 0.0)).abs() < 1e-3, "at {at}: {:?}", lane.points);
    }
    assert!(lane.points.iter().any(|p| (p.at, p.value) == (5300, -3.0)), "{:?}", lane.points);
    assert!(lane.points.iter().any(|p| (p.at, p.value) == (3700, -9.0)), "what is not up against it moves: {:?}", lane.points);
}

/// Random volume curves, with no locked clip, with clip c locked after a gap, with clip a moved between b and a locked c,
/// and with c locked straight after b: after a Shuffle trim of clip b's start, its end or both (in or out), every sample
/// of audio that is still there plays at the level it played at before, and new audio at the end at the level b ended
/// with. Points can go anywhere, inside the clips or outside them.
#[test]
fn shuffle_trim_keeps_the_level_of_every_sample_that_stays() {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: i64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.unsigned_abs()) as i64
    };
    let mut wrong = Vec::new();
    for case in 0..2000 {
        let (mut s, t, [a, b, c]) = three_clips();
        match case % 4 {
            1 => s.find_clip_mut(c).unwrap().time_locked = true,
            2 => {
                s.find_clip_mut(a).unwrap().start = 3500;
                s.find_clip_mut(c).unwrap().time_locked = true;
            }
            3 => {
                let lock = s.find_clip_mut(c).unwrap();
                lock.start = 3000;
                lock.time_locked = true;
            }
            _ => {}
        }
        let points: Vec<(Samples, f32)> = (0..next(8)).map(|_| (next(6500), -(next(400) as f32) / 10.0)).collect();
        level_b(&mut s, t, &points);
        let start = (next(3) > 0).then(|| next(3000));
        let end = (start.is_none() || next(2) == 1).then(|| 1000 + next(3500));
        let before = s.clone();
        if trim_clip(&mut s, b, start, end, true).is_none() {
            continue;
        }
        let [old, new] = [&before, &s].map(|s| s.track(t).unwrap().lane(&AutoParam::Volume).unwrap().clone());
        let (was, is) = (before.find_clip(b).unwrap().1, s.find_clip(b).unwrap().1);
        let ended = was.source_offset() + was.length;
        for file in ended.max(is.source_offset())..is.source_offset() + is.length {
            let now = is.start + file - is.source_offset();
            if (new.value_at(now, 0.0) - old.value_at(was.end() - 1, 0.0)).abs() > 1e-3 {
                wrong.push((case, points.clone(), (start, end), was.end() - 1, now));
                break;
            }
        }
        // Each sample of each clip, found again by where it is in the file.
        for x in before.track(t).unwrap().clips() {
            let y = s.find_clip(x.id).unwrap().1;
            for at in x.start..x.end() {
                let file = at - x.start + x.source_offset();
                if (y.source_offset()..y.source_offset() + y.length).contains(&file) {
                    let now = y.start + file - y.source_offset();
                    if (new.value_at(now, 0.0) - old.value_at(at, 0.0)).abs() > 1e-3 {
                        wrong.push((case, points.clone(), (start, end), at, now));
                        break;
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} clips play at another level, the first: {:?}", wrong.len(), wrong.first());
}

/// Clip c locked straight after clip b, so nothing ripples, and the only points outside both clips: the rest of b moves
/// back 500 but clip c doesn't move, and each keeps the level it had.
#[test]
fn shuffle_start_trim_keeps_the_ramp_where_the_clip_and_a_locked_clip_move_apart() {
    let (mut s, t, [_, b, c]) = three_clips();
    s.find_clip_mut(c).unwrap().time_locked = true;
    level_b(&mut s, t, &[(0, 0.0), (4000, -40.0)]);
    trim_clip(&mut s, b, Some(1500), None, true);
    let lane = s.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    let near = |at: Samples, db: f32| (lane.value_at(at, 0.0) - db).abs() < 1e-3;
    assert!(near(2000, -25.0) && near(3500, -35.0), "b's sample from 2500 and c's at 3500: {:?}", lane.points);
}
