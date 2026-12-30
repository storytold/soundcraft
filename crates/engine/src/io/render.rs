#[cfg(test)]
use super::FileFormat;
pub(crate) use super::import::{
    RENDER_BLOCK, Render, RenderOut, RenderedFiles, add_rendered, add_whole, begin_rendered, copy_blocks, end_rendered, go_on, render_audio,
    take_rendered,
};
use super::import::{RenderFolder, collect_blocks};
#[cfg(test)]
use super::midi::{MAX_MIDI_METERS, MAX_MIDI_TEMPOS, MAX_MIDI_TRACKS, import_midi_bytes};
#[cfg(test)]
use super::{AudioBuffer, import::add_source};
use super::{Clip, ClipContent, Engine, EngineError, Range, Result, Samples, Session, TrackId, TrackKind};

/// Render one track and reject unreadable streamed media before replacing or exporting audio.
pub(crate) fn render_track_checked(
    s: &Session,
    track: TrackId,
    range: Range,
    label: &str,
    render: fn(&Session, TrackId, Range) -> Vec<Vec<f32>>,
) -> Result<Vec<Vec<f32>>> {
    let before = soundcraft_mix::track_read_failures(s, track, range);
    let audio = render(s, track, range);
    if soundcraft_mix::track_read_failures(s, track, range) > before {
        return Err(EngineError::Io(format!("{label}: a streamed source could not be read")));
    }
    Ok(audio)
}

/// Hands the clips of `track` over `range` to `out` as [`soundcraft_mix::render_clips`] renders them,
/// a block at a time, and fails like [`render_track_checked`] when streamed media can't be read.
pub(crate) fn render_clips_to(s: &Session, track: TrackId, range: Range, label: &str, out: &mut RenderOut) -> Result<()> {
    let mut render = soundcraft_mix::ClipsRender::new(s, track, range);
    checked_blocks(s, track, range, label, || {
        while let Some((block, n)) = render.next_block(RENDER_BLOCK) {
            out(block, n)?;
        }
        Ok(())
    })
}

/// All of what [`render_clips_to`] hands over, in memory: at most what one offline render holds.
pub(crate) fn render_clips_whole(s: &Session, track: TrackId, range: Range, label: &str) -> Result<Vec<Vec<f32>>> {
    render_clips_within(s, track, range, label, soundcraft_mix::MAX_RENDER_SAMPLES)
}

/// [`render_clips_whole`] of at most `most` samples, all channels together: memory is taken for no
/// more than that, however long the range is.
fn render_clips_within(s: &Session, track: TrackId, range: Range, label: &str, most: usize) -> Result<Vec<Vec<f32>>> {
    let channels = s.track(track).map_or(1, |t| t.channels().max(1));
    let frames = usize::try_from(range.len()).unwrap_or(0).min(most / channels);
    let range = Range::new(range.start, range.start.saturating_add(Samples::try_from(frames).unwrap_or(Samples::MAX)));
    collect_blocks(channels, frames, |out| render_clips_to(s, track, range, label, out))
}

fn checked_blocks(s: &Session, track: TrackId, range: Range, label: &str, render: impl FnOnce() -> Result<()>) -> Result<()> {
    let before = soundcraft_mix::track_read_failures(s, track, range);
    render()?;
    if soundcraft_mix::track_read_failures(s, track, range) > before {
        return Err(EngineError::Io(format!("{label}: a streamed source could not be read")));
    }
    Ok(())
}

/// Consolidate `r` on an audio playlist into a clip backed by a rendered source. The clip covers
/// the whole range, silence included; a range too long to render is refused rather than shortened.
pub fn consolidate(e: &mut Engine, cmd: &str, t: TrackId, r: Range) -> Result<bool> {
    let s = e.session();
    let Some(tr) = s.track(t).filter(|tr| tr.kind.has_playlist() && !tr.kind.is_midi() && tr.kind != TrackKind::Video) else {
        return Ok(false);
    };
    let start = r.start.max(0);
    let len = r.end.saturating_sub(start);
    if len <= 0 {
        return Ok(false);
    }
    let max = soundcraft_mix::MAX_RENDER_SAMPLES / tr.channels().max(1);
    if usize::try_from(len).map_or(true, |n| n > max) {
        let secs = max as f64 / s.sample_rate.as_f64();
        return Err(crate::cmd::bad(cmd, format!("selection is too long to consolidate on `{}` (at most {secs:.0} s)", tr.name)));
    }
    let r = Range::new(start, start + len);
    let name = format!("{}_consolidated", tr.name);
    let run = |out: &mut RenderOut| render_clips_to(s, t, r, &tr.name, out);
    let frames = usize::try_from(len).unwrap_or(usize::MAX);
    let audio = render_audio(s, RenderFolder::for_session(e).as_ref(), &Render { name: &name, channels: tr.channels().max(1), frames, run: &run })?;
    let s = e.session_mut();
    let src = add_rendered(s, &name, audio);
    crate::edit::clear_range(s, t, r, false);
    let cid = s.new_clip_id();
    crate::edit::place_clip(s, t, Clip::audio(cid, name, src, 0, r.start, r.len()));
    Ok(true)
}

/// The most frames of `channels`-channel audio one offline render holds.
pub fn render_limit(channels: usize) -> usize {
    soundcraft_mix::MAX_RENDER_SAMPLES / channels.max(1)
}

/// Refuses `len` frames of `name` past `max`, where a render would cut the audio short.
pub fn refuse_longer(s: &Session, cmd: &str, name: &str, verb: &str, len: Samples, max: usize) -> Result<()> {
    if len <= Samples::try_from(max).unwrap_or(Samples::MAX) {
        return Ok(());
    }
    let secs = max as f64 / s.sample_rate.as_f64();
    Err(crate::cmd::bad(cmd, format!("`{name}` is too long to {verb} (at most {secs:.0} s)")))
}

/// Render clip gain into a new source and reset the clip's gain.
pub fn render_clip_gain(e: &mut Engine, cmd: &str, id: soundcraft_model::ClipId) -> Result<bool> {
    let s = e.session();
    let Some((t, c)) = s.find_clip(id).map(|(t, c)| (t, c.clone())) else { return Ok(false) };
    if !c.is_audio() {
        return Ok(false);
    }
    refuse_longer(s, cmd, &c.name, "render", c.length, render_limit(s.track(t).map_or(1, |x| x.channels())))?;
    let mut c2 = c.clone();
    c2.fade_in = Default::default();
    c2.fade_out = Default::default();
    let mut tmp = s.clone();
    if let Some(pl) = tmp.track_mut(t).and_then(|x| x.playlist_mut()) {
        pl.clips = vec![c2];
    }
    let name = format!("{}_gain", c.name);
    let run = |out: &mut RenderOut| render_clips_to(&tmp, t, c.range(), &c.name, out);
    let channels = s.track(t).map_or(1, |x| x.channels().max(1));
    let frames = usize::try_from(c.range().len()).unwrap_or(0);
    let audio = render_audio(s, RenderFolder::for_session(e).as_ref(), &Render { name: &name, channels, frames, run: &run })?;
    let s = e.session_mut();
    let src = add_rendered(s, &name, audio);
    if let Some(cl) = s.find_clip_mut(id) {
        cl.content = ClipContent::Audio { source: src, offset: 0 };
        cl.gain_db = 0.0;
        cl.gain_env.clear();
        // The new source is the clip as it already sounds, stretch included.
        // Keeping the old ratio would play that audio through the stretch again.
        cl.stretch = 1.0;
    }
    Ok(true)
}

/// Commit a track's inserts into a new audio track (Track › Commit).
pub fn commit_track(e: &mut Engine, t: TrackId) -> Result<Option<TrackId>> {
    let s = e.session();
    let Some(tr) = s.track(t) else { return Ok(None) };
    if !tr.kind.is_audio_path() || tr.kind == TrackKind::Master {
        return Ok(None);
    }
    let end = tr.clips().iter().map(Clip::end).max().unwrap_or(0);
    if end <= 0 {
        return Ok(None);
    }
    let fmt = tr.format;
    if fmt.channels() > soundcraft_mix::MAX_CHANNELS {
        return Err(EngineError::BadParams(
            "track.commit".into(),
            format!("track commit supports at most {} channels; cannot render {}", soundcraft_mix::MAX_CHANNELS, fmt.label()),
        ));
    }
    let too_long = || EngineError::BadParams("track.commit".into(), format!("`{}` is too long to commit within the offline render limit", tr.name));
    let end = end.checked_add(s.sample_rate.samples(2.0)).ok_or_else(too_long)?;
    let frames = usize::try_from(end).map_err(|_| too_long())?;
    // The shared renderer uses a stereo main mix for mono, then folds it back to mono.
    // Reject requests it would truncate before rendering or replacing the source track.
    if frames > soundcraft_mix::MAX_RENDER_SAMPLES / fmt.channels().max(2) {
        return Err(too_long());
    }
    let range = Range::new(0, end);
    let name = format!("{}.cm", tr.name);
    let mixer = tr.mixer.clone();
    let run = |out: &mut RenderOut| checked_blocks(s, t, range, &tr.name, || crate::hosted::render_pre_fader(s, t, range, out));
    let audio = render_audio(s, RenderFolder::for_session(e).as_ref(), &Render { name: &name, channels: fmt.channels(), frames, run: &run })?;
    let s = e.session_mut();
    let src = add_rendered(s, &name, audio);
    let nt = s.add_track(TrackKind::Audio, fmt, Some(&name));
    if let (Some(idx), Some(new_idx)) = (s.track_index(t), s.track_index(nt)) {
        let tr = s.tracks.remove(new_idx);
        s.tracks.insert((idx + 1).min(s.tracks.len()), tr);
    }
    let cid = s.new_clip_id();
    if let Some(ntr) = s.track_mut(nt) {
        ntr.mixer.volume_db = mixer.volume_db;
        ntr.mixer.output = mixer.output.clone();
        ntr.mixer.sends = mixer.sends.clone();
        if let Some(pl) = ntr.playlist_mut() {
            pl.clips.push(Clip::audio(cid, name, src, 0, 0, range.len()));
        }
    }
    if let Some(old) = s.track_mut(t) {
        old.inactive = true;
        old.hidden = true;
    }
    Ok(Some(nt))
}

pub fn sanitize_name(n: &str) -> String {
    let s: String = n.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') { c } else { '_' }).collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() { "untitled".into() } else { s.chars().take(100).collect() }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn a_midi_track_name_is_cut_to_a_length_that_can_be_drawn() {
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
        let smf = soundcraft_midi::Smf { tracks: vec![soundcraft_midi::SmfTrack { name: "n".repeat(1_000_000), sequence }], ..Default::default() };
        let mut e = Engine::default();
        let ids = import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf).unwrap(), 0, false).unwrap();
        let track = e.session().track(ids[0]).unwrap();
        assert_eq!((track.name.len(), track.clips()[0].name.len()), (soundcraft_model::MAX_NAME_CHARS, soundcraft_model::MAX_NAME_CHARS));
    }

    #[test]
    fn a_controller_only_midi_track_is_imported_with_its_events() {
        let ctrls = vec![
            soundcraft_midi::CtrlEvent { tick: 0, channel: 0, kind: soundcraft_midi::CtrlKind::Cc(7), value: 100 },
            soundcraft_midi::CtrlEvent { tick: 480, channel: 0, kind: soundcraft_midi::CtrlKind::Cc(7), value: 64 },
            soundcraft_midi::CtrlEvent { tick: 960, channel: 0, kind: soundcraft_midi::CtrlKind::Cc(7), value: 20 },
        ];
        let sequence = soundcraft_midi::Sequence { ctrls: ctrls.clone(), ..Default::default() };
        let smf = soundcraft_midi::Smf { tracks: vec![soundcraft_midi::SmfTrack { name: "Vol".into(), sequence }], ..Default::default() };
        let mut e = Engine::default();
        let ids = import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf).unwrap(), 0, false).unwrap();
        assert_eq!(ids.len(), 1);
        let track = e.session().track(ids[0]).unwrap();
        assert_eq!(track.instrument.as_ref().map(|i| i.plugin.as_str()), Some("subtractive_synth"));
        // The clip must reach past the last event, or playback skips it.
        assert!(track.clips()[0].end() > e.session().tempo.tick_to_samples(960, e.session().sample_rate));
        match &track.clips()[0].content {
            ClipContent::Midi { sequence } => assert_eq!(sequence.ctrls, ctrls),
            _ => panic!("expected a MIDI clip"),
        }
    }

    #[test]
    fn a_midi_file_with_stray_bytes_after_its_last_track_is_imported() {
        // #1528: a complete format-0 file followed by two line feeds, too short to be a chunk.
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
        let smf = soundcraft_midi::Smf { format: 0, tracks: vec![soundcraft_midi::SmfTrack { name: String::new(), sequence }], ..Default::default() };
        let mut bytes = soundcraft_midi::write_smf(&smf).unwrap();
        bytes.extend_from_slice(b"\n\n");
        let mut e = Engine::default();
        let ids = import_midi_bytes(&mut e, &bytes, 0, true).unwrap();
        assert_eq!(ids.len(), 1);
        match &e.session().track(ids[0]).unwrap().clips()[0].content {
            ClipContent::Midi { sequence } => assert_eq!(sequence.notes, vec![note]),
            _ => panic!("expected a MIDI clip"),
        }
        // Something that is no MIDI file is still refused, and leaves the session as it was.
        let mut e = Engine::default();
        assert!(import_midi_bytes(&mut e, b"RIFF\0\0\0\0WAVE", 0, true).is_err());
        assert!(e.session().tracks.is_empty());
    }

    #[test]
    fn a_midi_file_past_the_track_limit_is_refused_even_with_stray_bytes() {
        // Read leniently, the tracks past the limit would be left out without a word: the note in
        // the last one would be lost. The file stays refused, and the session as it was.
        let tracks = soundcraft_midi::MAX_TRACKS + 1;
        let mut bytes = b"MThd\0\0\0\x06\0\x01".to_vec();
        bytes.extend_from_slice(&u16::try_from(tracks).unwrap().to_be_bytes());
        bytes.extend_from_slice(&960u16.to_be_bytes());
        for _ in 1..tracks {
            bytes.extend_from_slice(b"MTrk\0\0\0\x04\0\xFF\x2F\0");
        }
        // A note on, a quarter note later its note off, then End of Track.
        bytes.extend_from_slice(b"MTrk\0\0\0\x0D\0\x90\x3C\x64\x87\x40\x80\x3C\x40\0\xFF\x2F\0");
        bytes.extend_from_slice(b"\n\n");
        let mut e = Engine::default();
        let err = import_midi_bytes(&mut e, &bytes, 0, true).unwrap_err();
        assert!(err.to_string().contains("too many tracks"), "{err}");
        assert!(e.session().tracks.is_empty());
    }

    #[test]
    fn a_midi_file_past_the_event_limit_is_refused_after_a_damaged_track() {
        // The strict reader stops at track 1's damage, before track 2 reaches the event limit; read
        // leniently, track 2's note after the limit (pitch 72) would be lost without a word.
        let mut damaged = b"\0\x3C\x40".to_vec(); // a data byte with no status before it
        damaged.extend_from_slice(b"\0\xFF\x2F\0");
        let mut long = b"\0\x90\x3C\x64".to_vec();
        for _ in 0..soundcraft_midi::MAX_EVENTS {
            long.extend_from_slice(b"\0\x3C\0"); // running status: note off
        }
        long.extend_from_slice(b"\0\x90\x48\x64\x87\x40\x80\x48\x40\0\xFF\x2F\0");
        let mut bytes = b"MThd\0\0\0\x06\0\x01\0\x02\x03\xC0".to_vec();
        for body in [&damaged, &long] {
            bytes.extend_from_slice(b"MTrk");
            bytes.extend_from_slice(&u32::try_from(body.len()).unwrap().to_be_bytes());
            bytes.extend_from_slice(body);
        }
        assert!(!matches!(soundcraft_midi::read_smf(&bytes), Err(soundcraft_midi::MidiError::TooManyEvents(_)) | Ok(_)));
        let mut e = Engine::default();
        let err = import_midi_bytes(&mut e, &bytes, 0, true).unwrap_err();
        assert!(err.to_string().contains("events"), "{err}");
        assert!(e.session().tracks.is_empty());
    }

    #[test]
    fn midi_longer_than_a_day_is_refused() {
        let held = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: (1 << 28) - 1 };
        let sequence = soundcraft_midi::Sequence { notes: vec![held], ..Default::default() };
        let smf = soundcraft_midi::Smf { tracks: vec![soundcraft_midi::SmfTrack { name: String::new(), sequence }], ..Default::default() };
        let err = import_midi_bytes(&mut Engine::default(), &soundcraft_midi::write_smf(&smf).unwrap(), 0, false).unwrap_err();
        assert!(err.to_string().contains("longer than 24 hours"), "{err}");
    }

    #[test]
    fn a_refused_midi_file_leaves_the_session_untouched() {
        // Track 1 fits; track 2 is longer than a day. Before the import is refused, nothing of
        // track 1, nor the file's tempo and meter changes, may have reached the session.
        let note = |length| soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length };
        let short = soundcraft_midi::Sequence { notes: vec![note(960)], ..Default::default() };
        let held = soundcraft_midi::Sequence { notes: vec![note((1 << 28) - 1)], ..Default::default() };
        let smf = soundcraft_midi::Smf {
            tracks: vec![
                soundcraft_midi::SmfTrack { name: "fits".into(), sequence: short },
                soundcraft_midi::SmfTrack { name: "too long".into(), sequence: held },
            ],
            tempos: vec![(0, 91.0)],
            meters: vec![(0, 7, 8)],
            ..Default::default()
        };
        let mut e = Engine::default();
        let before = e.session().clone();
        let (revision, dirty) = (e.revision, e.is_dirty());
        let err = import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf).unwrap(), 0, true).unwrap_err();
        assert!(err.to_string().contains("MIDI track 2: longer than 24 hours"), "{err}");
        assert_eq!(e.session().tracks.len(), before.tracks.len());
        assert_eq!(e.session().tempo, before.tempo);
        assert_eq!(*e.session(), before);
        assert_eq!((e.revision, e.is_dirty()), (revision, dirty), "a refused file is not an edit");
    }

    #[test]
    fn midi_with_more_meter_changes_than_scores_have_is_refused() {
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
        let meters = (0..=MAX_MIDI_METERS as i64).map(|bar| (bar * 3840, 4, 4)).collect();
        let smf = soundcraft_midi::Smf { tracks: vec![soundcraft_midi::SmfTrack { name: String::new(), sequence }], meters, ..Default::default() };
        let err = import_midi_bytes(&mut Engine::default(), &soundcraft_midi::write_smf(&smf).unwrap(), 0, true).unwrap_err();
        assert!(err.to_string().contains("meter changes"), "{err}");
    }

    /// A MIDI file with more tempo changes than MAX_MIDI_TEMPOS is refused without mutating the session.
    #[test]
    fn midi_with_more_tempo_changes_than_performances_have_is_refused() {
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
        let smf = |n: usize| soundcraft_midi::Smf {
            tracks: vec![soundcraft_midi::SmfTrack { name: String::new(), sequence: sequence.clone() }],
            tempos: (0..n as i64).map(|beat| (beat * 960, 100.0 + (beat % 40) as f64)).collect(),
            ..Default::default()
        };
        let mut e = Engine::default();
        let err = import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf(MAX_MIDI_TEMPOS + 1)).unwrap(), 0, true).unwrap_err();
        assert!(err.to_string().contains("tempo changes"), "{err}");
        assert_eq!((e.session().tempo.tempos().len(), e.session().tracks.len()), (1, 0), "nothing is imported");
        import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf(MAX_MIDI_TEMPOS)).unwrap(), 0, true).unwrap();
        assert_eq!(e.session().tempo.tempos().len(), MAX_MIDI_TEMPOS);
    }

    /// A MIDI file with more tracks than MAX_MIDI_TRACKS is refused without mutating the session.
    #[test]
    fn midi_with_more_tracks_than_supported_is_refused() {
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
        let smf = |n: usize| soundcraft_midi::Smf {
            tracks: (0..n).map(|i| soundcraft_midi::SmfTrack { name: format!("Tr {i}"), sequence: sequence.clone() }).collect(),
            ..Default::default()
        };
        let mut e = Engine::default();
        let err = import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf(MAX_MIDI_TRACKS + 1)).unwrap(), 0, false).unwrap_err();
        assert!(err.to_string().contains("tracks"), "{err}");
        assert_eq!(e.session().tracks.len(), 0, "no tracks imported");
        import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf(MAX_MIDI_TRACKS)).unwrap(), 0, false).unwrap();
        assert_eq!(e.session().tracks.len(), MAX_MIDI_TRACKS);
    }

    /// Consecutive equal tempo events in a MIDI file are collapsed to actual tempo changes.
    #[test]
    fn midi_collapses_equal_consecutive_tempos() {
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
        let smf = soundcraft_midi::Smf {
            tracks: vec![soundcraft_midi::SmfTrack { name: String::new(), sequence }],
            tempos: vec![(0, 120.0), (960, 120.0), (1920, 140.0), (2880, 140.0), (3840, 100.0)],
            ..Default::default()
        };
        let mut e = Engine::default();
        import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf).unwrap(), 0, true).unwrap();
        let tempos = e.session().tempo.tempos();
        assert_eq!(tempos.len(), 3);
        assert!((tempos[0].bpm - 120.0).abs() < 1e-3);
        assert!((tempos[1].bpm - 140.0).abs() < 1e-3);
        assert!((tempos[2].bpm - 100.0).abs() < 1e-3);
    }

    /// A MIDI file replaces an existing session tempo event even if the MIDI file has consecutive equal tempos.
    #[test]
    fn midi_import_replaces_differing_existing_session_tempo() {
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
        let smf = soundcraft_midi::Smf {
            tracks: vec![soundcraft_midi::SmfTrack { name: String::new(), sequence }],
            tempos: vec![(0, 120.0), (960, 120.0)],
            ..Default::default()
        };
        let mut e = Engine::default();
        e.session_mut().tempo.set_tempo(960, 80.0).unwrap();
        assert_eq!(e.session().tempo.tempo_at_tick(960), 80.0);
        import_midi_bytes(&mut e, &soundcraft_midi::write_smf(&smf).unwrap(), 0, true).unwrap();
        assert_eq!(e.session().tempo.tempo_at_tick(960), 120.0);
    }

    #[test]
    fn new_sources_take_the_first_free_file_name() {
        let mut s = Session::default();
        let buf = || AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4]] };
        add_source(&mut s, "k", buf(), Some("Audio Files/k-02.wav"), FileFormat::Wav);
        let mut path = || {
            let id = add_source(&mut s, "k", buf(), None, FileFormat::Wav);
            s.source(id).map(|x| x.path.clone()).unwrap_or_default()
        };
        assert_eq!([path(), path(), path()], ["Audio Files/k.wav", "Audio Files/k-2.wav", "Audio Files/k-3.wav"]);
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod long_render_tests {
    use super::super::session::StreamThreshold;
    use super::super::{Arc, SourceAudio, open_session, save_session};
    use super::*;
    use serde_json::{Value, json};
    use soundcraft_model::{ChannelFormat, SourceId};

    const LEN: i64 = 24_000;

    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("soundcraft-long-render-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }

        fn session(&self, name: &str) -> String {
            self.0.join(name).join(format!("{name}.scraft")).to_string_lossy().into_owned()
        }

        fn audio_files(&self, name: &str) -> Vec<std::path::PathBuf> {
            std::fs::read_dir(self.0.join(name).join("Audio Files")).into_iter().flatten().map(|f| f.unwrap().path()).collect()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A session with one stereo clip, going past full scale, on one track; its track and clip.
    fn session_with_a_clip() -> (Engine, u64, u64) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let left: Vec<f32> = (0..LEN).map(|i| (i as f32 * 0.03).sin() * 1.5).collect();
        let right = left.iter().map(|v| v * -0.5).collect();
        let src = add_source(s, "Vox", AudioBuffer { sample_rate: 48_000, channels: vec![left, right] }, None, FileFormat::Wav);
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vox"));
        let id = s.new_clip_id();
        let mut clip = Clip::audio(id, "Vox", src, 0, 0, LEN);
        clip.gain_db = -3.0;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
        (e, t.0, id.0)
    }

    fn audio(e: &Engine, id: SourceId) -> Arc<SourceAudio> {
        Arc::clone(e.session().pool.get(id).unwrap())
    }

    fn samples(e: &Engine, id: SourceId) -> Vec<Vec<f32>> {
        soundcraft_mix::whole(&audio(e, id)).unwrap().buffer.channels.clone()
    }

    fn mix(e: &Engine) -> Vec<Vec<f32>> {
        e.session().tracks.iter().flat_map(|t| soundcraft_mix::render_clips(e.session(), t.id, Range::new(0, LEN * 2))).collect()
    }

    fn consolidate_all(e: &mut Engine, track: u64) {
        e.execute("edit.consolidate", &json!({"tracks": [track], "start": 0, "end": LEN})).unwrap();
    }

    /// However long the range is, a render held in memory takes no more of it than it may, and that
    /// much of it is the same.
    #[test]
    fn a_render_in_memory_takes_no_more_than_the_limit() {
        let (e, t, _) = session_with_a_clip();
        let (s, t, most) = (e.session(), TrackId(t), 3_000);
        let some = render_clips_within(s, t, Range::new(0, soundcraft_time::MAX_POSITION), "Vox", most).unwrap();
        assert!(some.iter().map(Vec::capacity).sum::<usize>() <= most);
        let all = render_clips_whole(s, t, Range::new(0, LEN), "Vox").unwrap();
        assert!(!some[0].is_empty() && some.iter().zip(&all).all(|(some, all)| all.starts_with(some)));
    }

    /// Every command that renders audio leaves a long result on disk, not in memory,
    /// once the session has a folder, and it sounds the same as one held in memory. Undo, Redo, the
    /// next save and opening the session again all use that one file.
    #[test]
    fn a_long_render_in_a_saved_session_plays_from_disk() {
        let dir = Dir::new("saved");
        // The clip itself is held in memory while the session is first saved.
        type Params = fn(u64, u64) -> Value;
        let commands: [(&str, Params); 14] = [
            ("edit.consolidate", |t, _| json!({"tracks": [t], "start": 0, "end": LEN})),
            ("clip.gain_render", |_, c| json!({"clips": [c]})),
            ("track.commit", |t, _| json!({"tracks": [t]})),
            ("track.split_into_mono", |t, _| json!({"tracks": [t]})),
            ("audiosuite.process", |_, c| json!({"process": "reverse", "clips": [c]})),
            ("audiosuite.process", |_, c| json!({"process": "invert", "clips": [c]})),
            ("audiosuite.process", |_, c| json!({"process": "gain", "params": {"db": 3.0}, "clips": [c]})),
            ("audiosuite.process", |_, c| json!({"process": "duplicate", "clips": [c]})),
            ("audiosuite.process", |_, c| json!({"process": "maximizer", "clips": [c]})),
            ("audiosuite.process", |t, _| json!({"process": "signal_generator", "tracks": [t], "start": 0, "end": LEN})),
            ("edit.tce_to_timeline", |_, c| json!({"clips": [c], "start": 0, "end": LEN * 2})),
            ("clip.effects_render", |_, c| json!({"clips": [c]})),
            ("clip.elastic_properties", |_, c| json!({"clips": [c], "ratio": 1.5})),
            ("clip.remove_pitch_shift", |_, c| json!({"clips": [c]})),
        ];
        for (n, (command, params)) in commands.into_iter().enumerate() {
            let what = format!("{command} ({n})");
            let clip = |stretch: f64| {
                let (mut e, t, c) = session_with_a_clip();
                let s = e.session_mut();
                s.find_clip_mut(soundcraft_model::ClipId(c)).unwrap().stretch = stretch;
                s.track_mut(TrackId(t)).unwrap().elastic = (command == "clip.elastic_properties").then(|| "polyphonic".to_string());
                (e, t, c)
            };
            let stretch = if command == "clip.remove_pitch_shift" { 1.5 } else { 1.0 };
            let (mut held, t, c) = clip(stretch);
            held.execute(command, &params(t, c)).unwrap_or_else(|err| panic!("{what}: {err}"));

            let (mut e, t, c) = clip(stretch);
            let name = format!("Song{n}");
            save_session(&mut e, &dir.session(&name)).unwrap();
            let before = (e.session().sources.len(), dir.audio_files(&name).len());
            let _threshold = StreamThreshold::set(1_000);
            e.execute(command, &params(t, c)).unwrap();

            let new: Vec<SourceId> = e.session().sources[before.0..].iter().map(|s| s.id).collect();
            assert!(!new.is_empty() && new.len() == held.session().sources.len() - before.0, "{what}");
            for (id, in_memory) in new.iter().zip(&held.session().sources[before.0..]) {
                let st = soundcraft_mix::streamed(&audio(&e, *id)).unwrap_or_else(|| panic!("{what}: held in memory"));
                assert!(dir.audio_files(&name).iter().any(|f| f == st.path()), "{what}: {}", st.path().display());
                assert!(samples(&e, *id) == samples(&held, in_memory.id), "{what}: the audio differs");
            }
            let sound = mix(&e);
            assert!(sound == mix(&held), "{what}: the session sounds different");

            assert!(e.undo() && e.redo(), "{what}");
            assert!(mix(&e) == sound, "{what}: Redo");
            assert_eq!(save_session(&mut e, &dir.session(&name)).unwrap(), 0, "{what}: the save wrote the audio again");
            assert_eq!(dir.audio_files(&name).len(), before.1 + new.len(), "{what}");
            let mut back = Engine::default();
            assert!(open_session(&mut back, dir.session(&name)).unwrap().is_empty(), "{what}");
            assert!(mix(&back) == sound, "{what}: opened again");
        }
    }

    /// Each new track gets its own channel, also where the audio split plays from disk itself.
    #[test]
    fn splitting_audio_that_plays_from_disk_keeps_left_and_right_apart() {
        let dir = Dir::new("split");
        let (mut e, t, _) = session_with_a_clip();
        let want = samples(&e, e.session().sources[0].id);
        save_session(&mut e, &dir.session("Song")).unwrap();
        let _threshold = StreamThreshold::set(1_000);
        open_session(&mut e, dir.session("Song")).unwrap();
        assert!(soundcraft_mix::streamed(&audio(&e, e.session().sources[0].id)).is_some());
        e.execute("track.split_into_mono", &json!({"tracks": [t]})).unwrap();
        let split: Vec<Vec<f32>> = e.session().sources[1..].iter().flat_map(|s| samples(&e, s.id)).collect();
        assert!(split == want);
    }

    /// Undo can bring back a document from before a Save As. What is rendered then still belongs to
    /// the session that is open, not to the folder it was copied from.
    #[test]
    fn a_long_render_goes_to_the_open_sessions_folder_after_undo() {
        let dir = Dir::new("save-as");
        let (mut e, t, _) = session_with_a_clip();
        save_session(&mut e, &dir.session("Old")).unwrap();
        e.execute("track.new", &json!({"kind": "audio"})).unwrap();
        save_session(&mut e, &dir.session("New")).unwrap();
        e.undo();
        let old = dir.audio_files("Old").len();
        let _threshold = StreamThreshold::set(1_000);
        consolidate_all(&mut e, t);
        let st = soundcraft_mix::streamed(&audio(&e, e.session().sources.last().unwrap().id)).unwrap();
        assert!(st.path().starts_with(dir.0.join("New")), "{}", st.path().display());
        assert_eq!(dir.audio_files("Old").len(), old);
    }

    /// A command that fails after it rendered something puts the session back, so the file it wrote
    /// goes too. One that worked keeps its file whatever fails after it.
    #[test]
    fn a_failed_command_leaves_no_file_behind() {
        let dir = Dir::new("failed");
        let (mut e, t, _) = session_with_a_clip();
        let s = e.session_mut();
        let long = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Too long"));
        let id = s.new_clip_id();
        let clip = Clip::audio(id, "Too long", s.sources[0].id, 0, i64::MAX / 4, LEN);
        s.track_mut(long).unwrap().playlist_mut().unwrap().clips.push(clip);
        save_session(&mut e, &dir.session("Song")).unwrap();
        let _threshold = StreamThreshold::set(1_000);
        consolidate_all(&mut e, t);
        let (files, sound) = (dir.audio_files("Song").len(), mix(&e));
        assert!(e.execute("track.commit", &json!({"tracks": [t, long.0]})).is_err());
        assert_eq!(dir.audio_files("Song").len(), files);
        assert!(mix(&e) == sound);
        // (the first of the two tracks is what renders before the failure)
        e.execute("track.commit", &json!({"tracks": [t]})).unwrap();
        assert_eq!(dir.audio_files("Song").len(), files + 1);
        // One that worked inside a command that then fails goes with it.
        let outer = begin_rendered();
        consolidate_all(&mut e, t);
        assert_eq!(dir.audio_files("Song").len(), files + 2);
        end_rendered(outer, true);
        assert_eq!(dir.audio_files("Song").len(), files + 1);
    }

    /// A clip whose file has gone missing keeps its name to itself: a new render must not become
    /// that clip's audio the next time the session is opened.
    #[test]
    fn a_long_render_never_takes_the_name_of_a_missing_file() {
        let dir = Dir::new("missing");
        let (mut e, t, _) = session_with_a_clip();
        save_session(&mut e, &dir.session("Song")).unwrap();
        let _threshold = StreamThreshold::set(1_000);
        consolidate_all(&mut e, t);
        save_session(&mut e, &dir.session("Song")).unwrap();
        let lost = soundcraft_mix::streamed(&audio(&e, e.session().sources.last().unwrap().id)).unwrap().path().to_path_buf();
        drop(e);
        std::fs::remove_file(&lost).unwrap();

        let (mut e, t) = (Engine::default(), t);
        assert!(!open_session(&mut e, dir.session("Song")).unwrap().is_empty(), "the file is reported missing");
        let other = e.session().sources[0].id;
        let s = e.session_mut();
        let id = s.new_clip_id();
        s.track_mut(TrackId(t)).unwrap().playlist_mut().unwrap().clips = vec![Clip::audio(id, "Vox", other, 0, 0, LEN)];
        consolidate_all(&mut e, t);
        assert!(soundcraft_mix::streamed(&audio(&e, e.session().sources.last().unwrap().id)).is_some());
        assert!(!lost.exists(), "the render took the missing file's name");
    }

    /// So does one that only the saved session, or an undone step, still plays.
    #[test]
    fn a_long_render_never_takes_a_name_the_saved_session_uses() {
        let dir = Dir::new("undone");
        let (mut e, t, _) = session_with_a_clip();
        save_session(&mut e, &dir.session("Song")).unwrap();
        let _threshold = StreamThreshold::set(1_000);
        consolidate_all(&mut e, t);
        save_session(&mut e, &dir.session("Song")).unwrap();
        let path = |e: &Engine| soundcraft_mix::streamed(&audio(e, e.session().sources.last().unwrap().id)).unwrap().path().to_path_buf();
        let saved = path(&e);
        e.undo();
        std::fs::remove_file(&saved).unwrap();
        consolidate_all(&mut e, t);
        assert_ne!(path(&e), saved, "the saved session would come back playing this render");
    }

    /// A track preset's sampler finds its sample in a long render too, and plays it from memory.
    #[test]
    fn a_preset_finds_its_sample_in_a_long_render() {
        let dir = Dir::new("preset");
        let (mut e, t, _) = session_with_a_clip();
        save_session(&mut e, &dir.session("Song")).unwrap();
        let _threshold = StreamThreshold::set(1_000);
        consolidate_all(&mut e, t);
        let render = e.session().sources.last().unwrap().id;
        let file = soundcraft_mix::streamed(&audio(&e, render)).unwrap().path().to_path_buf();
        let preset = dir.0.join("preset.json");
        let midi = |e: &mut Engine| {
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            e.session().tracks.last().unwrap().id
        };
        let mut other = Engine::default();
        let from = midi(&mut other);
        other.execute("mix.sampler_load", &json!({"track": from, "path": file})).unwrap();
        other.execute("track.save_preset", &json!({"track": from, "path": preset})).unwrap();

        let to = midi(&mut e);
        let r = e.execute("track.load_preset", &json!({"tracks": [to], "path": preset})).unwrap();
        assert_eq!(e.session().track(to).unwrap().instrument.as_ref().unwrap().sample, Some(render), "{r}");
        assert!(audio(&e, render).buffer.frames() > 0, "the sampler has nothing to play");
    }

    /// With nowhere to write it (a session never saved, or a folder that can't be written), a long
    /// render still works from memory, and the next save writes it.
    #[test]
    fn a_long_render_with_nowhere_to_go_is_kept_until_the_save() {
        let dir = Dir::new("nowhere");
        for blocked in [false, true] {
            let (mut e, t, _) = session_with_a_clip();
            if blocked {
                save_session(&mut e, &dir.session("Song")).unwrap();
                std::fs::remove_dir_all(dir.0.join("Song").join("Audio Files")).unwrap();
                std::fs::write(dir.0.join("Song").join("Audio Files"), b"in the way").unwrap();
            }
            let _threshold = StreamThreshold::set(1_000);
            consolidate_all(&mut e, t);
            let src = e.session().sources.last().unwrap();
            assert!(src.unsaved && soundcraft_mix::streamed(&audio(&e, src.id)).is_none(), "blocked: {blocked}");
            let sound = mix(&e);
            let name = format!("Copy{blocked}");
            save_session(&mut e, &dir.session(&name)).unwrap();
            let mut back = Engine::default();
            assert!(open_session(&mut back, dir.session(&name)).unwrap().is_empty());
            assert!(mix(&back) == sound, "blocked: {blocked}");
        }
    }

    /// A disk that fills up while a render is written to it: the part written goes, and the render
    /// is held in memory, as in a folder that can't be written.
    #[test]
    fn a_disk_that_fills_up_halfway_leaves_no_part_of_the_render() {
        use super::super::import::BLOCKS_UNTIL_FULL;
        let dir = Dir::new("full");
        let (mut e, t, _) = session_with_a_clip();
        let sound = mix(&e);
        save_session(&mut e, &dir.session("Song")).unwrap();
        let files = dir.audio_files("Song").len();
        let _threshold = StreamThreshold::set(1_000);
        for blocks in [0, 3] {
            BLOCKS_UNTIL_FULL.set(Some(blocks));
            consolidate_all(&mut e, t);
            let left = BLOCKS_UNTIL_FULL.take();
            assert_eq!(left, Some(0), "the render got as far as the full disk");
            let src = e.session().sources.last().unwrap();
            assert!(src.unsaved && soundcraft_mix::streamed(&audio(&e, src.id)).is_none());
            assert_eq!(dir.audio_files("Song").len(), files);
            assert!(mix(&e) == sound);
            assert!(e.undo());
        }
    }

    /// A render that stops halfway, whatever stops it, leaves no file and nothing in the session.
    #[test]
    fn a_render_that_stops_halfway_leaves_no_file() {
        let dir = Dir::new("stops");
        let (mut e, ..) = session_with_a_clip();
        save_session(&mut e, &dir.session("Song")).unwrap();
        let files = dir.audio_files("Song").len();
        let _threshold = StreamThreshold::set(1_000);
        let folder = RenderFolder::for_session(&e);
        type Stop = fn() -> Result<()>;
        let stops: [Stop; 3] = [|| Err(EngineError::Io("the source is gone".into())), || panic!("a plugin fell over"), || Ok(())];
        for (n, stop) in stops.into_iter().enumerate() {
            let run = |out: &mut RenderOut| {
                out(&[vec![0.5; 4_000]], 4_000)?;
                assert_eq!(dir.audio_files("Song").len(), files + 1, "it is written as it is made");
                stop()
            };
            let render = Render { name: "Vox", channels: 1, frames: 8_000, run: &run };
            let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render_audio(e.session(), folder.as_ref(), &render).map(|_| ())));
            assert!(!matches!(made, Ok(Ok(()))), "stop {n}");
            assert_eq!(dir.audio_files("Song").len(), files, "stop {n}");
        }
    }

    /// A clip whose file breaks while it is rendered fails the command, and the session is as before.
    #[test]
    fn a_clip_that_cannot_be_read_leaves_no_file() {
        let dir = Dir::new("unread");
        let (mut e, t, c) = session_with_a_clip();
        save_session(&mut e, &dir.session("Song")).unwrap();
        let _threshold = StreamThreshold::set(1_000);
        open_session(&mut e, dir.session("Song")).unwrap();
        let played = soundcraft_mix::streamed(&audio(&e, e.session().sources[0].id)).unwrap().path().to_path_buf();
        // (cut short behind the back of the session that plays it)
        std::fs::OpenOptions::new().write(true).open(&played).unwrap().set_len(60_000).unwrap();
        let before = (e.session().sources.len(), dir.audio_files("Song").len());
        for (command, params) in [
            ("edit.consolidate", json!({"tracks": [t], "start": 0, "end": LEN})),
            ("clip.gain_render", json!({"clips": [c]})),
            ("track.commit", json!({"tracks": [t]})),
            ("track.split_into_mono", json!({"tracks": [t]})),
            ("audiosuite.process", json!({"process": "invert", "clips": [c]})),
            ("audiosuite.process", json!({"process": "maximizer", "clips": [c]})),
        ] {
            assert!(e.execute(command, &params).is_err(), "{command}");
            assert_eq!((e.session().sources.len(), dir.audio_files("Song").len()), before, "{command}");
        }
    }

    fn offered(e: &mut Engine, command: &str, params: &Value) {
        let done = e.work(command, params).unwrap().run().unwrap();
        assert!(e.offer_work(done), "{command}");
    }

    type Call = (&'static str, fn(u64, u64) -> Value);

    /// What can run on a worker thread: one of each kind.
    const APART: [Call; 11] = [
        ("edit.consolidate", |t, _| json!({"tracks": [t], "start": 0, "end": LEN})),
        ("audiosuite.process", |_, c| json!({"process": "gain", "params": {"db": 3.0}, "clips": [c]})),
        ("audiosuite.process", |_, c| json!({"process": "maximizer", "clips": [c]})),
        ("audiosuite.process", |_, c| json!({"process": "normalize", "clips": [c]})),
        ("audiosuite.process", |_, c| json!({"process": "pitch_shift", "params": {"semitones": 3.0}, "clips": [c]})),
        ("audiosuite.process", |t, _| json!({"process": "signal_generator", "tracks": [t], "start": 0, "end": LEN})),
        ("track.commit", |t, _| json!({"tracks": [t]})),
        ("track.bounce", |t, _| json!({"tracks": [t]})),
        ("track.split_into_mono", |t, _| json!({"tracks": [t]})),
        ("clip.gain_render", |_, c| json!({"clips": [c]})),
        ("clip.effects_render", |_, c| json!({"clips": [c]})),
    ];

    /// Run on a worker thread, a command does what it does run at once: the same document and audio,
    /// one step with the same name, the same answer. The session's own audio is shared, not copied.
    #[test]
    fn a_command_run_apart_does_the_same() {
        let dir = Dir::new("apart");
        for (n, (command, params)) in APART.into_iter().enumerate() {
            for saved in [false, true] {
                let what = format!("{command} ({n}, saved: {saved})");
                let make = |name: &str| {
                    let (mut e, t, c) = session_with_a_clip();
                    if saved {
                        save_session(&mut e, &dir.session(name)).unwrap();
                    }
                    (e, params(t, c))
                };
                let (mut at_once, p) = make(&format!("A{n}"));
                let (mut e, _) = make(&format!("B{n}"));
                let _threshold = StreamThreshold::set(1_000);
                let answer = at_once.execute(command, &p).unwrap();

                let before = e.session_arc();
                let work = e.work(command, &p).unwrap();
                let follow = work.follow();
                let done = std::thread::scope(|s| {
                    let run = || {
                        let _threshold = StreamThreshold::set(1_000);
                        work.run()
                    };
                    s.spawn(run).join().unwrap().unwrap()
                });
                assert!(Arc::ptr_eq(&before, &e.session_arc()), "{what}: the session changed before the result was used");
                assert!(follow.progress() > 0.9, "{what}: {}", follow.progress());
                assert!(e.offer_work(done), "{what}");
                assert_eq!(e.execute(command, &p).unwrap(), answer, "{what}");

                assert_eq!(e.session().tracks, at_once.session().tracks, "{what}");
                assert_eq!(e.undo_history(), at_once.undo_history(), "{what}");
                assert_eq!(e.journal, at_once.journal, "{what}");
                assert!(mix(&e) == mix(&at_once), "{what}: it sounds different");
                let first = e.session().sources[0].id;
                assert!(Arc::ptr_eq(&audio(&e, first), before.pool.get(first).unwrap()), "{what}: the audio was copied");
                let made = e.session().sources.last().unwrap().id;
                assert_eq!(soundcraft_mix::streamed(&audio(&e, made)).is_some(), saved, "{what}");
                let after = e.session_arc();
                assert!(e.undo() && e.session().tracks == before.tracks && e.redo() && e.session().tracks == after.tracks, "{what}");
            }
        }
    }

    /// Cancelled, failed, never used, or no longer fitting: the session stays as it was, and the files
    /// it wrote are gone.
    #[test]
    fn a_command_run_apart_and_not_used_leaves_nothing() {
        let dir = Dir::new("unused");
        for (n, (command, params)) in APART.into_iter().enumerate() {
            let what = format!("{command} ({n})");
            let (mut e, t, c) = session_with_a_clip();
            let name = format!("Song{n}");
            save_session(&mut e, &dir.session(&name)).unwrap();
            let (files, p) = (dir.audio_files(&name), params(t, c));
            let _threshold = StreamThreshold::set(1_000);
            let before = e.session_arc();

            let work = e.work(command, &p).unwrap();
            work.follow().cancel();
            assert!(work.run().is_err(), "{what}");
            assert_eq!(dir.audio_files(&name), files, "{what}: cancelled");

            let done = e.work(command, &p).unwrap().run().unwrap();
            assert!(dir.audio_files(&name).len() > files.len(), "{what}");
            drop(done);
            assert_eq!(dir.audio_files(&name), files, "{what}: dropped");
            assert!(Arc::ptr_eq(&before, &e.session_arc()) && !e.can_undo(), "{what}");

            let done = e.work(command, &p).unwrap().run().unwrap();
            e.execute("clip.gain", &json!({"clips": [c], "db": -9.0})).unwrap();
            let (edited, steps) = (e.session_arc(), e.undo_history());
            assert!(!e.offer_work(done), "{what}: the clip changed");
            assert_eq!(dir.audio_files(&name), files, "{what}: the clip changed");

            // One offered and then not asked for does not answer another call.
            offered(&mut e, command, &p);
            e.execute("transport.stop", &json!({})).unwrap();
            assert_eq!(dir.audio_files(&name), files, "{what}: another command ran");
            assert!(e.session().tracks == edited.tracks && e.undo_history() == steps, "{what}");
        }
        let (e, t, _) = session_with_a_clip();
        assert!(e.work("edit.consolidate", &json!({"tracks": [t], "start": 5, "end": 5})).unwrap().run().is_err());
    }

    /// The commands that only listen to the audio do what they do run at once too, and stop when they
    /// are cancelled.
    #[test]
    fn a_command_that_listens_to_audio_runs_apart_too() {
        let make = || {
            let mut e = Engine::default();
            let s = e.session_mut();
            let tone = |i: i64| if (48_000..96_000).contains(&i) { 0.0 } else { (i as f32 * 0.03).sin() * 0.5 };
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![(0..144_000).map(tone).collect()] };
            let src = add_source(s, "Vox", audio, None, FileFormat::Wav);
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
            let clip = Clip::audio(s.new_clip_id(), "Vox", src, 0, 0, 144_000);
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
            (e, json!({"tracks": [t.0], "start": 0, "end": 144_000}))
        };
        for command in ["edit.separate_at_transients", "edit.strip_silence", "edit.copy_audio_as_midi"] {
            let ((mut at_once, p), (mut e, _)) = (make(), make());
            let answer = at_once.execute(command, &p).unwrap();
            let (before, clipboard) = (e.session_arc(), e.clipboard.clone());

            let work = e.work(command, &p).unwrap();
            work.follow().cancel();
            assert!(work.run().is_err(), "{command}: cancelled");
            let work = e.work(command, &p).unwrap();
            let follow = work.follow();
            let done = work.run().unwrap();
            assert!(follow.progress() > 0.9, "{command}: {}", follow.progress());
            assert!(Arc::ptr_eq(&before, &e.session_arc()) && e.clipboard == clipboard, "{command}: too early");

            assert!(e.offer_work(done), "{command}");
            assert_eq!(e.execute(command, &p).unwrap(), answer, "{command}");
            assert_eq!(e.session().tracks, at_once.session().tracks, "{command}");
            assert_eq!(e.undo_history(), at_once.undo_history(), "{command}");
            assert_eq!(e.clipboard, at_once.clipboard, "{command}");
            assert!(e.session().tracks != before.tracks || e.clipboard != clipboard, "{command}: did nothing");
        }
    }

    /// A commit through a hosted plugin says that this thread has to render it, and doesn't run without.
    #[test]
    fn a_commit_through_a_hosted_plugin_asks_for_this_thread() {
        let (mut e, t, _) = session_with_a_clip();
        e.execute("track.new", &json!({"format": "stereo"})).unwrap();
        let other = e.session().tracks[1].id;
        e.session_mut().track_mut(other).unwrap().mixer.inserts[1] = Some(soundcraft_model::Insert::new("clap:does.not.exist"));
        for command in ["track.commit", "track.bounce"] {
            let work = |tracks: Value| e.work(command, &json!({"tracks": tracks})).unwrap();
            let asks = |tracks: Value| work(tracks).hosted().is_some();
            assert!(!asks(json!([t])) && asks(json!([other.0])) && asks(json!([t, other.0])), "{command}");
            assert!(work(json!([t])).run().is_ok() && work(json!([other.0])).run().is_err(), "{command}");
        }
    }

    /// When the disk fills up, the thread with the hosted plugins renders the track again, for memory.
    #[test]
    fn a_disk_that_fills_up_has_the_hosted_plugins_play_again() {
        use super::super::import::BLOCKS_UNTIL_FULL;
        let dir = Dir::new("hosted-full");
        let (mut e, t, _) = session_with_a_clip();
        // (not installed: it stands for one, and lets the sound through)
        e.session_mut().tracks[0].mixer.inserts[1] = Some(soundcraft_model::Insert::new("clap:does.not.exist"));
        save_session(&mut e, &dir.session("Song")).unwrap();
        let files = dir.audio_files("Song").len();
        let params = json!({"tracks": [t]});
        let mut work = e.work("track.commit", &params).unwrap();
        let mut hosted = work.hosted().unwrap();
        let worker = std::thread::spawn(move || {
            let _threshold = StreamThreshold::set(1_000);
            BLOCKS_UNTIL_FULL.set(Some(3));
            let done = work.run();
            (done, BLOCKS_UNTIL_FULL.take())
        });
        while !worker.is_finished() {
            hosted.step(|| true);
            std::thread::yield_now();
        }
        let (done, left) = worker.join().unwrap();
        assert_eq!(left, Some(0), "the render got as far as the full disk");
        assert!(e.offer_work(done.unwrap()));
        e.execute("track.commit", &params).unwrap();
        let made = e.session().sources.last().unwrap().id;
        assert!(soundcraft_mix::streamed(&audio(&e, made)).is_none());
        assert_eq!(dir.audio_files("Song").len(), files);
        let start = &samples(&e, made)[0][..LEN as usize];
        assert!(start[..4_000].iter().any(|x| x.abs() > 0.5) && start[20_000..].iter().any(|x| x.abs() > 0.5));
    }

    /// What a plugin's window, playback or a scroll changes meanwhile is kept, and Undo takes back
    /// the command alone.
    #[test]
    fn a_command_run_apart_keeps_mixer_automation_and_view_changes() {
        let (mut e, t, c) = session_with_a_clip();
        let p = json!({"process": "reverse", "clips": [c]});
        let done = e.work("audiosuite.process", &p).unwrap().run().unwrap();
        e.execute("mix.volume", &json!({"track": t, "db": -7.0})).unwrap();
        e.execute("automation.set_point", &json!({"track": t, "param": "volume", "at": 100, "value": -3.0})).unwrap();
        e.execute("edit.select", &json!({"start": 10, "end": 20})).unwrap();
        e.execute("view.scroll", &json!({"to": 500})).unwrap();
        let now = e.session_arc();
        assert!(e.offer_work(done));
        e.execute("audiosuite.process", &p).unwrap();
        let (was, is) = (&now.tracks[0], &e.session().tracks[0]);
        assert!(is.mixer == was.mixer && is.automation == was.automation && e.session().edit == now.edit);
        assert!(is.playlists != was.playlists);
        assert!(e.undo() && e.session().tracks == now.tracks);
    }

    /// Clip Effects are kept with the view settings. Rendering them takes them off the clip, also when
    /// the view scrolled meanwhile, and leaves another clip's alone.
    #[test]
    fn rendering_clip_effects_apart_takes_them_off_while_the_view_scrolls() {
        let (mut e, t, c) = session_with_a_clip();
        e.execute("edit.duplicate", &json!({"tracks": [t], "start": 0, "end": LEN})).unwrap();
        let other = e.session().track(TrackId(t)).unwrap().clips().iter().map(|c| c.id.0).find(|id| *id != c).unwrap();
        for clip in [c, other] {
            e.execute("clip.effects_set", &json!({"clips": [clip], "params": {"gain": 3.0}})).unwrap();
        }
        let effects = |e: &Engine, clip: u64| e.session().edit.values.keys().any(|k| k.starts_with(&format!("clip_fx.{clip}.")));
        assert!(effects(&e, c) && effects(&e, other));
        let p = json!({"clips": [c]});
        let render = |e: &Engine| e.work("clip.effects_render", &p).unwrap().run().unwrap();

        let done = render(&e);
        e.execute("view.scroll", &json!({"to": 500})).unwrap();
        let view = e.session().edit.clone();
        assert!(e.offer_work(done));
        e.execute("clip.effects_render", &p).unwrap();
        assert!(!effects(&e, c) && effects(&e, other));
        let mut now = e.session().edit.clone();
        let of_c = format!("clip_fx.{c}.");
        now.values.extend(view.values.iter().filter(|(k, _)| k.starts_with(&of_c)).map(|(k, v)| (k.clone(), *v)));
        assert!(now == view, "the scrolled view stays");
        assert!(e.undo() && effects(&e, c));

        // Changed while they were rendered, they aren't what was heard.
        let done = render(&e);
        e.execute("clip.effects_set", &json!({"clips": [c], "params": {"gain": 6.0}})).unwrap();
        assert!(!e.offer_work(done));
    }

    /// Moving the playhead during the run takes away the selection the command began with. It is
    /// used all the same.
    #[test]
    fn a_command_run_apart_outlives_its_selection() {
        let (mut e, t, _) = session_with_a_clip();
        e.execute("edit.select", &json!({"tracks": [t], "start": 0, "end": LEN})).unwrap();
        e.session_mut().edit.selected_clips.clear();
        let none = json!({});
        let done = e.work("edit.consolidate", &none).unwrap().run().unwrap();
        e.execute("transport.locate", &json!({"at": 2 * LEN})).unwrap();
        assert!(e.work("edit.consolidate", &none).is_err(), "nothing is selected any more");
        assert!(e.offer_work(done));
        assert_eq!(e.execute("edit.consolidate", &none).unwrap(), json!({"consolidated": 1}));
    }

    /// A file only Redo still uses keeps its name.
    #[test]
    fn a_command_run_apart_leaves_the_files_of_undo_and_redo() {
        let dir = Dir::new("names");
        let (mut e, t, c) = session_with_a_clip();
        save_session(&mut e, &dir.session("Song")).unwrap();
        let _threshold = StreamThreshold::set(1_000);
        let p = APART[0].1(t, c);
        e.execute("edit.consolidate", &p).unwrap();
        let redone = std::path::PathBuf::from(&e.session().sources.last().unwrap().path);
        assert!(e.undo());
        std::fs::remove_file(&redone).unwrap();
        offered(&mut e, "edit.consolidate", &p);
        e.execute("edit.consolidate", &p).unwrap();
        assert_ne!(std::path::PathBuf::from(&e.session().sources.last().unwrap().path), redone);
    }
}
