#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
//! The files here are our own, written from the format's schema; none was exported by another program.
use super::*;

/// A song at 120 bpm with one audio track, `t1`, whose lane holds `lane`.
fn song(lane: &str) -> Song {
    with(r#"<Track contentType="audio" id="t1" name="Vox"/>"#, &format!(r#"<Lanes track="t1">{lane}</Lanes>"#), "")
}

fn with(tracks: &str, lanes: &str, rest: &str) -> Song {
    read(xml(tracks, lanes, rest).as_bytes()).unwrap()
}

fn xml(tracks: &str, lanes: &str, rest: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Project version="1.0"><Application name="Test" version="1"/>
        <Transport><Tempo unit="bpm" value="120"/><TimeSignature numerator="4" denominator="4"/></Transport>
        <Structure>{tracks}</Structure><Arrangement><Lanes timeUnit="beats">{lanes}</Lanes>{rest}</Arrangement></Project>"#
    )
}

fn audio(seconds: f64) -> String {
    format!(r#"<Audio channels="1" duration="{seconds}" sampleRate="48000"><File path="audio/a.wav"/></Audio>"#)
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

#[track_caller]
fn places(song: &Song, expected: &[(f64, f64, f64)]) {
    let got: Vec<_> = song.tracks[0].clips.iter().map(|c| (c.start, c.length, c.offset)).collect();
    let same = got.len() == expected.len() && got.iter().zip(expected).all(|(a, b)| near(a.0, b.0) && near(a.1, b.1) && near(a.2, b.2));
    assert!(same, "start, length and offset in seconds: {got:?}, not {expected:?}");
}

#[test]
fn a_clip_in_beats_plays_a_file_in_seconds() {
    // Two beats in, four beats long, from one second into the file.
    let s =
        song(&format!(r#"<Clips><Clip name="Verse" time="2" duration="4" contentTimeUnit="seconds" playStart="1">{}</Clip></Clips>"#, audio(10.0)));
    places(&s, &[(1.0, 2.0, 1.0)]);
    let clip = &s.tracks[0].clips[0];
    assert_eq!((clip.name.as_str(), clip.file.path.as_str(), clip.file.external), ("Verse", "audio/a.wav", false));
    assert_eq!(clip.speed, 1.0);
    assert!(s.left_out.is_empty(), "{:?}", s.left_out);
}

#[test]
fn a_clip_without_a_length_takes_play_stop_or_the_file() {
    let clip = |attributes: &str| song(&format!(r#"<Clips><Clip time="2" contentTimeUnit="seconds" {attributes}>{}</Clip></Clips>"#, audio(3.0)));
    places(&clip(r#"playStart="0.5" playStop="2""#), &[(1.0, 1.5, 0.5)]);
    places(&clip(""), &[(1.0, 3.0, 0.0)]);
    // Its fade-out ends with the file, also when the clip around it ends later.
    let faded = clip(r#"playStart="0.5" fadeTimeUnit="seconds" fadeOutTime="1""#);
    places(&faded, &[(1.0, 2.5, 0.5)]);
    assert!(near(faded.tracks[0].clips[0].fade_out, 1.0) && faded.tracks[0].clips[0].gain.is_empty());
    let inner = format!(r#"<Clip time="0" contentTimeUnit="seconds" fadeTimeUnit="seconds" fadeOutTime="1">{}</Clip>"#, audio(3.0));
    let nested = song(&format!(r#"<Clips><Clip time="0" duration="10"><Clips>{inner}</Clips></Clip></Clips>"#));
    places(&nested, &[(0.0, 3.0, 0.0)]);
    assert!(near(nested.tracks[0].clips[0].fade_out, 1.0) && nested.left_out.is_empty(), "{:?}", nested.left_out);
    // A clip that holds others and says no end: named.
    let outer = song(&format!(r#"<Clips><Clip time="0" fadeOutTime="1"><Clips>{inner}</Clips></Clip></Clips>"#));
    assert!(outer.left_out.iter().any(|l| l.contains("Fade-outs of clips that hold")), "{:?}", outer.left_out);
}

#[test]
fn a_clip_longer_than_its_file_ends_with_it() {
    places(&song(&format!(r#"<Clips><Clip time="0" duration="8" contentTimeUnit="seconds">{}</Clip></Clips>"#, audio(3.0))), &[(0.0, 3.0, 0.0)]);
}

/// A clip inside a clip shows only what the outer one lets through.
#[test]
fn nested_clips_are_cut_to_the_outer_one() {
    let inner = format!(
        r#"<Clip time="0" duration="4" contentTimeUnit="seconds">{0}</Clip><Clip time="6" duration="4" contentTimeUnit="seconds">{0}</Clip>"#,
        audio(10.0)
    );
    let s = song(&format!(r#"<Clips><Clip time="8" duration="6" playStart="1"><Clips>{inner}</Clips></Clip></Clips>"#));
    places(&s, &[(4.0, 1.5, 0.5), (6.5, 0.5, 0.0)]);
}

#[test]
fn a_loop_repeats_until_the_clip_ends() {
    // Plays beats 1 to 4, then 2 to 4 again and again, for eight beats.
    let inner = format!(r#"<Clip time="0" duration="4" contentTimeUnit="seconds">{}</Clip>"#, audio(10.0));
    let s = song(&format!(r#"<Clips><Clip time="0" duration="8" playStart="1" loopStart="2" loopEnd="4"><Clips>{inner}</Clips></Clip></Clips>"#));
    places(&s, &[(0.0, 1.5, 0.5), (1.5, 1.0, 1.0), (2.5, 1.0, 1.0), (3.5, 0.5, 1.0)]);
}

#[test]
fn warps_that_only_convert_beats_play_at_the_files_own_speed() {
    let warps = |end: f64| {
        format!(
            r#"<Clips><Clip time="4" duration="8"><Warps contentTimeUnit="seconds" timeUnit="beats">{}<Warp time="0" contentTime="0"/><Warp time="8" contentTime="{end}"/></Warps></Clip></Clips>"#,
            audio(end)
        )
    };
    let s = song(&warps(4.0));
    places(&s, &[(2.0, 4.0, 0.0)]);
    assert!(s.left_out.is_empty(), "{:?}", s.left_out);
    // Three seconds of audio over eight beats, which take four: slowed down, which is left out by name.
    let s = song(&warps(3.0));
    places(&s, &[(2.0, 3.0, 0.0)]);
    assert!(near(s.tracks[0].clips[0].speed, 0.75));
    assert_eq!(s.left_out, ["Left out: Time stretching: these clips play at their own speed: a"]);
}

#[test]
fn a_song_that_changes_tempo_places_beats_by_it() {
    let tempo = r#"<TempoAutomation timeUnit="beats"><Target/><RealPoint time="0" value="120"/><RealPoint time="4" value="60"/></TempoAutomation>"#;
    let marker = r##"<Markers><Marker time="6" name="B" color="#ff8000"/><Marker time="2" name="A"/></Markers>"##;
    let s = with("", "", &format!("{marker}{tempo}"));
    let markers: Vec<_> = s.markers.iter().map(|m| (m.name.as_str(), m.at, m.color)).collect();
    assert_eq!(markers, [("A", 1.0, None), ("B", 4.0, Some([255, 128, 0]))]);
    assert_eq!(s.tempo.tempos().iter().map(|t| (t.tick / TICKS_PER_QUARTER, t.bpm)).collect::<Vec<_>>(), [(0, 120.0), (4, 60.0)]);
}

/// The time a ramp takes is `beats · 60 · ln(to / from) / (to - from)` seconds.
#[test]
fn a_tempo_ramp_takes_as_long_in_steps() {
    let tempo = r#"<TempoAutomation timeUnit="beats"><Target/><RealPoint time="0" value="60" interpolation="linear"/><RealPoint time="8" value="120"/></TempoAutomation>"#;
    let s = with("", "", &format!(r#"<Markers><Marker time="8" name="End"/></Markers>{tempo}"#));
    assert!(near(s.markers[0].at, 8.0 * 60.0 * 2f64.ln() / 60.0), "{}", s.markers[0].at);
}

#[test]
fn time_signatures_change_on_their_bar() {
    let list = r#"<TimeSignatureAutomation timeUnit="beats"><Target/><TimeSignaturePoint time="0" numerator="4" denominator="4"/><TimeSignaturePoint time="8" numerator="6" denominator="8"/></TimeSignatureAutomation>"#;
    let s = with("", "", list);
    let meters: Vec<_> = s.tempo.meters().iter().map(|m| (m.tick / TICKS_PER_QUARTER, m.numerator, m.denominator)).collect();
    assert_eq!(meters, [(0, 4, 4), (8, 6, 8)]);
    assert!(s.left_out.is_empty());
    let inside = with("", "", &list.replace(r#"time="8""#, r#"time="6""#));
    assert_eq!(inside.left_out, ["Time signature changes inside a bar came in at its start"]);
}

#[test]
fn time_signatures_listed_out_of_order_are_in_their_bars() {
    let list = r#"<TimeSignatureAutomation timeUnit="beats"><Target/><TimeSignaturePoint time="9" numerator="6" denominator="8"/><TimeSignaturePoint time="0" numerator="3" denominator="4"/></TimeSignatureAutomation>"#;
    let s = with("", "", list);
    let meters: Vec<_> = s.tempo.meters().iter().map(|m| (m.tick / TICKS_PER_QUARTER, m.numerator, m.denominator)).collect();
    assert_eq!(meters, [(0, 3, 4), (9, 6, 8)]);
    assert!(s.left_out.is_empty(), "{:?}", s.left_out);
}

#[test]
fn fades_and_a_crossfade_keep_their_lengths() {
    let clip = |time: &str, fades: &str| {
        format!(r#"<Clip time="{time}" duration="4" contentTimeUnit="seconds" playStart="1" {fades}>{}</Clip>"#, audio(10.0))
    };
    let s = song(&format!(
        "<Clips>{}{}</Clips>",
        clip("0", r#"fadeTimeUnit="beats" fadeInTime="1" fadeOutTime="0.5""#),
        clip("4", r#"fadeTimeUnit="seconds" fadeInTime="-0.25""#)
    ));
    // The second starts a quarter of a second early, on what is just before it in the file.
    places(&s, &[(0.0, 2.0, 1.0), (1.75, 2.25, 0.75)]);
    let fades: Vec<_> = s.tracks[0].clips.iter().map(|c| (c.fade_in, c.fade_out)).collect();
    assert!(near(fades[0].0, 0.5) && near(fades[0].1, 0.25) && near(fades[1].0, 0.25) && near(fades[1].1, 0.0), "{fades:?}");
}

#[test]
fn a_clips_gain_line_is_in_db_from_its_start() {
    let gain = r#"<Points unit="linear"><Target expression="gain"/><RealPoint time="0" value="0.5" interpolation="linear"/><RealPoint time="2" value="1"/></Points>"#;
    let s = song(&format!(r#"<Clips><Clip time="4" duration="4" contentTimeUnit="seconds"><Lanes>{gain}{}</Lanes></Clip></Clips>"#, audio(10.0)));
    let line = &s.tracks[0].clips[0].gain;
    let (first, last) = (line[0], line[line.len() - 1]);
    assert!(near(first.0, 0.0) && (first.1 + 6.0206).abs() < 1e-3 && near(last.0, 2.0) && last.1 == 0.0, "{line:?}");
}

/// The level of a gain line at `at` seconds, as a factor.
fn level(line: &[(f64, f32)], at: f64) -> f64 {
    let (a, b) = line.windows(2).map(|w| (w[0], w[1])).find(|(a, b)| a.0 <= at && at < b.0).unwrap();
    10f64.powf((f64::from(a.1) + f64::from(b.1 - a.1) * (at - a.0) / (b.0 - a.0)) / 20.0)
}

/// A ramp is straight in the unit the file gives it in.
#[test]
fn a_ramp_is_straight_in_its_own_unit() {
    let gain = |unit: &str, to: &str| {
        let points = format!(
            r#"<Points unit="{unit}"><Target expression="gain"/><RealPoint time="0" value="1" interpolation="linear"/><RealPoint time="8" value="{to}"/></Points>"#
        );
        let s = song(&format!(r#"<Clips><Clip time="0" duration="8" contentTimeUnit="beats"><Lanes>{points}{}</Lanes></Clip></Clips>"#, audio(10.0)));
        s.tracks[0].clips[0].gain.clone()
    };
    for to in [0.0, 0.25, 2.0] {
        let line = gain("linear", &to.to_string());
        for at in [0.1, 1.0, 2.0, 3.0, 3.9] {
            let (got, wanted) = (level(&line, at), 1.0 + (to - 1.0) * at / 4.0);
            assert!((got / wanted - 1.0).abs() < 0.012, "to {to} at {at}: {got}, not {wanted}");
        }
    }
    assert_eq!(gain("decibel", "-60"), [(0.0, 1.0), (4.0, -60.0)]);
}

/// 60 bpm for four beats, then 180. The line is halfway after four of its eight beats, not after half of its time.
#[test]
fn a_ramp_in_beats_is_straight_through_a_tempo_change() {
    for (unit, to, half) in [("decibel", "-60", 10f64.powf(-1.5)), ("linear", "0.5", 0.75)] {
        let from = if unit == "decibel" { "0" } else { "1" };
        let line = format!(
            r#"<Points unit="{unit}"><Target expression="gain"/><RealPoint time="0" value="{from}" interpolation="linear"/><RealPoint time="8" value="{to}"/></Points>"#
        );
        let clips = format!(r#"<Clips><Clip time="0" duration="8" contentTimeUnit="beats"><Lanes>{line}{}</Lanes></Clip></Clips>"#, audio(10.0));
        let tempo = r#"<TempoAutomation timeUnit="beats"><RealPoint time="0" value="60"/><RealPoint time="4" value="180"/></TempoAutomation>"#;
        let s = with(r#"<Track contentType="audio" id="t1" name="Vox"/>"#, &format!(r#"<Lanes track="t1">{clips}</Lanes>"#), tempo);
        let got = level(&s.tracks[0].clips[0].gain, 4.0);
        assert!((got / half - 1.0).abs() < 0.001, "{unit}: {got}, not {half}");
    }
}

#[test]
fn a_pan_goes_by_its_own_range() {
    for (pan, place) in [
        (r#"unit="percent" min="-100" max="100" value="0""#, 0.0),
        (r#"unit="percent" value="75""#, 0.5),
        (r#"unit="linear" min="0" max="1" value="0.5""#, 0.0),
        (r#"unit="linear" value="0.5""#, 0.5),
        (r#"unit="normalized" min="0" max="1" value="0.25""#, -0.5),
    ] {
        let s = with(&format!(r#"<Track contentType="audio" name="Vox"><Channel><Pan {pan}/></Channel></Track>"#), "", "");
        assert_eq!(s.tracks[0].pan, place, "{pan}");
    }
}

/// A fade reaches over all the clips in the clip that has it.
#[test]
fn a_fade_over_several_clips_goes_through_them_all() {
    let inner = format!(r#"<Clip time="0" duration="2" contentTimeUnit="seconds">{}</Clip>"#, audio(10.0));
    let s = song(&format!(
        r#"<Clips><Clip time="0" duration="16" loopStart="0" loopEnd="2" fadeTimeUnit="beats" fadeInTime="5" fadeOutTime="2"><Clips>{inner}</Clips></Clip></Clips>"#
    ));
    let clips = &s.tracks[0].clips;
    assert_eq!(clips.len(), 8);
    // 2.5 seconds of fade-in: two clips and a half. The fade-out is just the last one's.
    for at in [0.5, 1.0, 1.9, 2.25] {
        let clip = &clips[at as usize];
        let (got, wanted) = (level(&clip.gain, at - clip.start), (at / 2.5 * std::f64::consts::FRAC_PI_2).sin());
        assert!((got / wanted - 1.0).abs() < 0.012, "at {at}: {got}, not {wanted}");
    }
    assert!(clips[3..].iter().all(|c| c.gain.is_empty()) && clips.iter().all(|c| c.fade_in == 0.0));
    assert!(near(clips[7].fade_out, 1.0) && clips[..7].iter().all(|c| c.fade_out == 0.0));
}

#[test]
fn a_linked_clip_plays_the_timeline_it_names_and_a_circle_is_refused() {
    let first = format!(
        r#"<Clip time="0" duration="2"><Clips id="c1"><Clip time="0" duration="2" contentTimeUnit="seconds">{}</Clip></Clips></Clip>"#,
        audio(10.0)
    );
    places(&song(&format!(r#"<Clips>{first}<Clip time="6" duration="2" reference="c1"/></Clips>"#)), &[(0.0, 1.0, 0.0), (3.0, 1.0, 0.0)]);
    let circle = xml(
        r#"<Track contentType="audio" id="t1"/>"#,
        r#"<Lanes track="t1"><Clips id="c1"><Clip time="0" duration="2" reference="c1"/></Clips></Lanes>"#,
        "",
    );
    assert!(read(circle.as_bytes()).unwrap_err().to_string().contains("too deep"));
}

#[test]
fn tracks_keep_their_folder_mix_and_order() {
    let mix = r##"<Track contentType="tracks" id="f" name="Drums" color="#102030"><Channel role="submix"><Volume unit="decibel" value="-3"/></Channel>
        <Track contentType="audio" id="t1" name="Kick"><Channel audioChannels="1" solo="true"><Mute value="true"/><Pan unit="normalized" value="0.25"/><Volume unit="linear" value="0.5"/></Channel></Track></Track>
        <Track contentType="audio notes" id="m" name="Main"><Channel role="master"><Volume unit="linear" value="0"/></Channel></Track>"##;
    let s = with(mix, "", "");
    let tracks: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind, t.folder, t.pan, t.mute, t.solo)).collect();
    assert_eq!(
        tracks,
        [
            ("Drums", SongTrackKind::Folder, None, 0.0, false, false),
            ("Kick", SongTrackKind::Audio, Some(0), -0.5, true, true),
            ("Main", SongTrackKind::Master, None, 0.0, false, false)
        ]
    );
    let levels: Vec<_> = s.tracks.iter().map(|t| t.volume_db).collect();
    assert!((levels[0] + 3.0).abs() < 1e-3 && (levels[1] + 6.0206).abs() < 1e-3 && levels[2] == -144.0, "{levels:?}");
    assert_eq!((s.tracks[0].color, s.tracks[1].channels), (Some([16, 32, 48]), Some(1)));
}

#[test]
fn a_long_list_of_what_is_not_read_names_the_first_and_counts_the_rest_once() {
    let tracks: String = (0..30).map(|i| format!(r#"<Track contentType="notes" id="n{i}" name="Keys {}"/>"#, i % 15)).collect();
    let s = with(&tracks, "", "");
    let [line] = s.left_out.as_slice() else { panic!("{:?}", s.left_out) };
    assert!(line.contains("Keys 0, Keys 1,") && line.ends_with("Keys 9 and 5 more"), "{line}");
}

#[test]
fn what_is_not_read_is_named() {
    let tracks = r#"<Track contentType="notes" id="b" name="Bass"><Channel><Devices><Vst3Plugin deviceName="Synth" deviceRole="instrument"/></Devices><Sends><Send><Volume unit="linear" value="1"/></Send></Sends></Channel></Track>
        <Track contentType="audio" id="t1" name="Vox"/><Track id="e" name="Echo"><Channel role="effect"/></Track>"#;
    let lanes = r#"<Lanes track="b"><Clips><Clip time="0" duration="4"><Notes/></Clip></Clips></Lanes><Lanes track="t1"><Points><Target parameter="v"/></Points></Lanes>"#;
    let s = with(tracks, lanes, "");
    assert_eq!(s.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Vox"]);
    assert_eq!(
        s.left_out,
        [
            "Left out: Automation: Vox",
            "Left out: Effect, group and VCA channels: Echo",
            "Left out: MIDI and instrument tracks: Bass",
            "Left out: Plug-ins: Synth on Bass",
            "Left out: Sends: Bass"
        ]
    );
}

#[test]
fn damaged_and_hostile_files_are_refused() {
    let refused = |xml: &str| read(xml.as_bytes()).unwrap_err().to_string();
    assert!(refused("<Song/>").contains("isn't a DAWproject"));
    assert!(refused(r#"<Project version="2.0"/>"#).contains("version"));
    assert!(refused("<Project").contains("can't be read"));
    let track = r#"<Track contentType="audio" id="t1"/>"#;
    let clip = |clip: &str| xml(track, &format!(r#"<Lanes track="t1"><Clips>{clip}</Clips></Lanes>"#), "");
    assert!(refused(&clip(&format!(r#"<Clip time="NaN" duration="1">{}</Clip>"#, audio(1.0)))).contains("time="));
    // A tiny loop in a long clip would make millions of clips.
    let looped = format!(
        r#"<Clip time="0" duration="1000000" loopStart="0" loopEnd="0.0001"><Clips><Clip time="0" duration="1">{}</Clip></Clips></Clip>"#,
        audio(1.0)
    );
    assert!(refused(&clip(&looped)).contains("too many clips"));
    let deep = format!("{}{}", r#"<Track contentType="tracks">"#.repeat(60), "</Track>".repeat(60));
    assert!(refused(&xml(&deep, "", "")).contains("nested too deep"));
}

/// Content can start before the song does; it does so at the song's tempo.
#[test]
fn a_clip_trimmed_at_its_left_keeps_its_place_in_the_file_at_any_tempo() {
    let warps =
        r#"<Warps contentTimeUnit="seconds" timeUnit="beats">AUDIO<Warp time="0" contentTime="0"/><Warp time="16" contentTime="16"/></Warps>"#;
    let clip = format!(
        r#"<Lanes track="t1"><Clips><Clip time="0" duration="8" playStart="4">{}</Clip></Clips></Lanes>"#,
        warps.replace("AUDIO", &audio(20.0))
    );
    let xml = xml(r#"<Track contentType="audio" id="t1"/>"#, &clip, "").replace(r#"value="120""#, r#"value="60""#);
    let s = read(xml.as_bytes()).unwrap();
    places(&s, &[(0.0, 8.0, 4.0)]);
    assert!(s.left_out.is_empty(), "{:?}", s.left_out);
}

#[test]
fn a_warp_with_one_place_is_named_and_not_played() {
    for points in ["", r#"<Warp time="0" contentTime="0"/>"#, r#"<Warp time="1" contentTime="0"/><Warp time="1" contentTime="2"/>"#] {
        let warps = format!(r#"<Warps contentTimeUnit="seconds" timeUnit="beats">{}{points}</Warps>"#, audio(4.0));
        let s = song(&format!(r#"<Clips><Clip name="A" time="0" duration="4">{warps}</Clip></Clips>"#));
        assert!(s.tracks[0].clips.is_empty());
        assert_eq!(s.left_out, ["Left out: Clips without a usable warp: A"]);
    }
}

#[test]
fn the_gain_of_a_clip_adds_to_that_of_the_clip_around_it() {
    let gain = |points: &str| format!(r#"<Points unit="decibel"><Target expression="gain"/>{points}</Points>"#);
    let level = gain(r#"<RealPoint time="0" value="-6"/>"#);
    let inner = format!(r#"<Clips><Clip time="0" duration="4" contentTimeUnit="seconds"><Lanes>{level}{}</Lanes></Clip></Clips>"#, audio(10.0));
    let s = song(&format!(r#"<Clips><Clip time="0" duration="4"><Lanes>{level}{inner}</Lanes></Clip></Clips>"#));
    assert_eq!(s.tracks[0].clips[0].gain, [(0.0, -12.0)]);
    // A ramp and a step, each with a line of its own.
    assert_eq!(
        add_lines(&[(0.0, 0.0), (4.0, -8.0)], vec![(1.0, -1.0), (2.0, -1.0), (2.0, -3.0)]),
        [(0.0, -1.0), (1.0, -3.0), (2.0, -5.0), (2.0, -7.0), (4.0, -11.0)]
    );
}

#[test]
fn a_video_track_is_named() {
    let s = with(
        r#"<Track contentType="video" id="v" name="Film"/>"#,
        r#"<Lanes track="v"><Clips><Clip time="0" duration="4"><Video/></Clip></Clips></Lanes>"#,
        "",
    );
    assert!(s.tracks.is_empty());
    assert_eq!(s.left_out, ["Left out: Video tracks: Film"]);
}

/// Clips that each play the next list of clips twenty times, and many clips under one long gain line: small files that ask for
/// far more than any song.
#[test]
fn a_small_file_that_asks_for_endless_work_is_refused() {
    let track = r#"<Track contentType="audio" id="t1"/>"#;
    let refused =
        |lane: &str| read(xml(track, &format!(r#"<Lanes track="t1"><Clips>{lane}</Clips></Lanes>"#), "").as_bytes()).unwrap_err().to_string();
    let twenty = |id: usize| format!(r#"<Clip time="0" duration="1" reference="c{id}"/>"#).repeat(20);
    let lists: String = (0..9).map(|i| format!(r#"<Clip time="0" duration="1"><Clips id="c{i}">{}</Clips></Clip>"#, twenty(i + 1))).collect();
    let end = r#"<Clip time="0" duration="1"><Clips id="c9"/></Clip>"#;
    assert!(refused(&format!("{lists}{end}")).contains("too often"));
    let points: String = (0..5_000).map(|i| format!(r#"<RealPoint time="{i}" value="-1"/>"#)).collect();
    let clips = format!(r#"<Clip time="0" duration="1">{}</Clip>"#, audio(4.0)).repeat(5_000);
    let long = format!(
        r#"<Clip time="0" duration="4"><Lanes><Points unit="decibel"><Target expression="gain"/>{points}</Points><Clips>{clips}</Clips></Lanes></Clip>"#
    );
    assert!(refused(&long).contains("too often"));
}

/// Markers in a lane, and clips on a folder, the main fader or a track the file doesn't have.
#[test]
fn what_lies_on_no_audio_track_is_named() {
    let tracks = r#"<Track contentType="tracks audio" id="f" name="Band"/><Track id="m" name="Main"><Channel role="master"/></Track>
        <Track contentType="markers" id="k" name="Cues"/>"#;
    let lane = |id: &str| format!(r#"<Lanes track="{id}"><Clips><Clip time="0" duration="4">{}</Clip></Clips></Lanes>"#, audio(4.0));
    let markers = r#"<Lanes track="k"><Markers><Marker time="4" name="Verse"/></Markers></Lanes><Markers><Marker time="8"/></Markers>"#;
    let s = with(tracks, &[lane("f"), lane("m"), lane("gone"), markers.to_owned()].concat(), "");
    assert_eq!(
        s.left_out,
        [
            "Left out: Clips on a folder or the main fader: Band, Main",
            "Left out: Lanes of a track the file doesn't have: gone",
            "Left out: Marker tracks: Cues",
            "Left out: Markers on a track"
        ]
    );
}

/// Folder 0 holds folder 1, which holds `Inner`. Two folders that go to each other would never come out.
#[test]
fn a_track_goes_where_its_channel_does() {
    let outputs = |outer: &str, inner: &str, track: &str| {
        let s = with(
            &format!(
                r#"<Track contentType="tracks" id="a" name="Outer"><Channel id="ca" destination="{outer}"/>
                <Track contentType="tracks" id="b" name="Middle"><Channel id="cb" destination="{inner}"/>
                <Track contentType="audio" id="c" name="Inner"><Channel id="cc" destination="{track}"/></Track></Track></Track>
                <Track id="m" name="Main"><Channel id="cm" role="master"/></Track><Track id="e" name="Echo"><Channel id="ce" role="effect"/></Track>"#
            ),
            "",
            "",
        );
        let to: Vec<_> = s.tracks[..3].iter().map(|t| t.output).collect();
        (to, s.left_out.into_iter().filter(|l| l.contains("Outputs")).collect::<Vec<_>>())
    };
    use SongOutput::{Folder, Main, Track};
    assert_eq!(outputs("cm", "ca", "cm"), (vec![Main, Track(0), Main], vec![]));
    assert_eq!(outputs("cm", "cm", "ca"), (vec![Main, Main, Track(0)], vec![]));
    // Into a folder inside it, which goes on to the main fader: not a way round.
    assert_eq!(outputs("cb", "cm", "cm"), (vec![Track(1), Main, Main], vec![]));
    let named = |name: &str| vec![format!("Left out: Outputs to a channel that isn't a folder's or the main fader's: {name}")];
    assert_eq!(outputs("cb", "ca", "ce"), (vec![Folder, Track(0), Folder], named("Inner, Outer")));
}
