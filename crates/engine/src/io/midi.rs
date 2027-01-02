use super::{ChannelFormat, Clip, ClipContent, Engine, EngineError, Result, Samples, TrackId, TrackKind};

/// Most meter changes a MIDI file may bring into the tempo map; scores have a handful.
pub(super) const MAX_MIDI_METERS: usize = 10_000;
/// Most tempo changes a MIDI file may bring into the tempo map: conversions walk the tempo events.
pub(super) const MAX_MIDI_TEMPOS: usize = 10_000;
/// Most synth tracks a MIDI file may create in the session.
pub(super) const MAX_MIDI_TRACKS: usize = 512;
/// Marker insertion scans and sorts existing locations, so bound the import work.
const MAX_MIDI_MARKERS: usize = 1_000;

/// Import a Standard MIDI File as MIDI tracks (one per SMF track).
///
/// The file is checked in full before the session changes, so a refused file (too many tempo or
/// meter changes, tracks or markers, a track or marker beyond a day) leaves the session as it was: callers that
/// keep their own undo step, like the web shell, never see a half-applied import.
///
/// A sound file is read strictly. A damaged one is read leniently, as other MIDI readers do: with
/// stray bytes after the last track (#1528), a track length its End of Track contradicts or a
/// track cut short, what can be read is imported and what could not is logged. A file past the
/// reader's event or track limit is still refused, also when other damage comes first: read
/// leniently it would lose the rest without saying so. Something that is not a Standard MIDI File
/// is refused.
pub fn import_midi_bytes(e: &mut Engine, bytes: &[u8], at: Samples, tempo_map: bool) -> Result<Vec<TrackId>> {
    let smf = match soundcraft_midi::read_smf(bytes) {
        Ok(smf) => smf,
        Err(
            err @ (soundcraft_midi::MidiError::TooManyEvents(_)
            | soundcraft_midi::MidiError::TooManyTracks(_)
            | soundcraft_midi::MidiError::SysExTooLarge(_)),
        ) => {
            return Err(EngineError::Io(err.to_string()));
        }
        Err(_) => {
            let read = soundcraft_midi::read_smf_lenient(bytes).map_err(|err| EngineError::Io(err.to_string()))?;
            // The strict reader stops at the first damage, so a limit further on shows only here.
            if read.over_limit {
                return Err(EngineError::Io(format!(
                    "MIDI file exceeds a limit of {} events, {} tracks, or {} bytes of SysEx payload",
                    soundcraft_midi::MAX_EVENTS,
                    soundcraft_midi::MAX_TRACKS,
                    soundcraft_midi::MAX_SYSEX_BYTES
                )));
            }
            for warning in &read.warnings {
                log::warn!("MIDI import: {warning}");
            }
            read.smf
        }
    };
    if tempo_map {
        // Each meter is placed by walking the ones before it.
        if smf.meters.len() > MAX_MIDI_METERS {
            return Err(EngineError::Io(format!("MIDI file: more than {MAX_MIDI_METERS} meter changes")));
        }
        if smf.tempos.len() > MAX_MIDI_TEMPOS {
            return Err(EngineError::Io(format!("MIDI file: more than {MAX_MIDI_TEMPOS} tempo changes")));
        }
    }
    if smf.markers.len() > MAX_MIDI_MARKERS {
        return Err(EngineError::Io(format!("MIDI file: more than {MAX_MIDI_MARKERS} markers")));
    }
    let tracks_to_import =
        smf.tracks.iter().filter(|tr| !tr.sequence.notes.is_empty() || !tr.sequence.ctrls.is_empty() || !tr.sequence.sysex.is_empty()).count();
    if tracks_to_import > MAX_MIDI_TRACKS {
        return Err(EngineError::Io(format!("MIDI file: more than {MAX_MIDI_TRACKS} tracks")));
    }
    // Phase 1, read only: the tempo map the clips will be placed with, built apart from the
    // session. `session_mut` would already count as an edit (revision, unsaved mark).
    let s = e.session();
    let mut tempo = s.tempo.clone();
    // Where the clips start. With the file's tempo map they start on the whole tick nearest `at`,
    // the file's tick 0, so its notes and its tempo and meter changes share one origin: playback
    // reads a clip's first tick from its start, and a start inside a tick would read it from the
    // new tempo. That moves the clips from `at` by less than half a tick of the session's tempo.
    let mut origin = at;
    if tempo_map {
        // The file's changes move with its notes: its tick 0 is the session's tick at `at`, read
        // from the session's own map before any change goes in. A meter lands on the bar it falls
        // in, as `set_meter` places every meter.
        let offset = s.tempo.samples_to_ticks(at, s.sample_rate).max(0);
        origin = s.tempo.tick_to_samples(offset, s.sample_rate);
        for (tick, bpm) in &smf.tempos {
            let tick = tick.saturating_add(offset);
            if tempo.tempo_at_tick(tick) == *bpm {
                continue;
            }
            let _ = tempo.set_tempo(tick, *bpm);
        }
        for (tick, n, d) in &smf.meters {
            let _ = tempo.set_meter(tick.saturating_add(offset), u32::from(*n), u32::from(*d));
        }
    }
    let base_tick = tempo.samples_to_ticks(origin, s.sample_rate);
    let mut clips = Vec::new();
    for (i, tr) in smf.tracks.iter().enumerate() {
        if tr.sequence.notes.is_empty() && tr.sequence.ctrls.is_empty() && tr.sequence.sysex.is_empty() {
            continue;
        }
        // A controller on the clip's last tick would not play, so the clip runs one tick past the last one.
        let past_ctrls = tr.sequence.ctrls.iter().map(|c| c.tick.saturating_add(1)).max().unwrap_or(0);
        let past_sysex = tr.sequence.sysex.iter().map(|e| e.tick.saturating_add(1)).max().unwrap_or(0);
        let end_tick = base_tick.saturating_add(tr.sequence.end_tick().max(past_ctrls).max(past_sysex).max(1));
        let len = tempo.tick_to_samples(end_tick, s.sample_rate).saturating_sub(origin);
        if len > s.sample_rate.samples(86_400.0) {
            return Err(EngineError::Io(format!("MIDI track {}: longer than 24 hours", i + 1)));
        }
        clips.push((i, tr, len));
    }
    // Like playback, place each event on the session's whole tick, not before the clip's start.
    let mut markers = Vec::with_capacity(smf.markers.len());
    for (tick, name) in &smf.markers {
        let position = tempo.tick_to_samples(base_tick.saturating_add(*tick), s.sample_rate).max(origin);
        if position.saturating_sub(origin) > s.sample_rate.samples(86_400.0) {
            return Err(EngineError::Io("MIDI marker: more than 24 hours after import start".into()));
        }
        let mut name = name.clone();
        soundcraft_model::truncate_chars(&mut name, soundcraft_model::MAX_NAME_CHARS);
        markers.push((position, name));
    }
    // Phase 2: nothing can fail from here on.
    let s = e.session_mut();
    if tempo_map {
        s.tempo = tempo;
    }
    let mut out = Vec::new();
    for (i, tr, len) in clips {
        let mut name = if tr.name.trim().is_empty() { format!("MIDI {}", i + 1) } else { tr.name.clone() };
        soundcraft_model::truncate_chars(&mut name, soundcraft_model::MAX_NAME_CHARS);
        let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(&name));
        let drums = !tr.sequence.notes.is_empty() && tr.sequence.notes.iter().all(|n| n.channel == 9);
        if let Some(t) = s.track_mut(id) {
            t.instrument = Some(soundcraft_model::Insert::new(if drums { "drum_synth" } else { "subtractive_synth" }));
        }
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, id, Clip::midi(cid, name, origin, len.max(1), tr.sequence.clone()));
        out.push(id);
    }
    for (position, name) in markers {
        // Unlike the model's saturating successor, the engine allocator keeps location numbers unique.
        let number = crate::free_marker_number(s);
        let id = s.add_marker(&name, soundcraft_model::MarkerKind::Marker, position, position);
        if let Some(marker) = s.markers.iter_mut().find(|marker| marker.id == id) {
            marker.number = number;
        }
    }
    e.new_plugin_instances(&out);
    Ok(out)
}

/// Lets go of a sustain pedal still held at `end`, where the last clip of a track ends. Between clips it stays as it is,
/// as when the track plays.
fn release_sustain(ctrls: &mut Vec<soundcraft_midi::CtrlEvent>, end: i64) {
    let mut pedals: Vec<_> = ctrls.iter().filter(|c| c.kind == soundcraft_midi::CtrlKind::Cc(64) && c.tick < end).copied().collect();
    pedals.sort_by_key(|c| c.tick);
    let last: std::collections::BTreeMap<_, _> = pedals.into_iter().map(|c| (c.channel, c)).collect();
    ctrls.extend(last.into_values().filter(|c| c.value >= 64).map(|c| soundcraft_midi::CtrlEvent { tick: end, value: 0, ..c }));
}

/// Of notes that start together on one pitch and channel the last is the one a synth plays, and a file keeps only one of
/// them: gives them all its velocity. `notes` are in order by start and pitch.
fn play_as_the_last(notes: &mut [soundcraft_midi::Note]) {
    for together in notes.chunk_by_mut(|a, b| (a.start, a.pitch) == (b.start, b.pitch)) {
        let mut last = [None; 16];
        for n in together.iter_mut().rev() {
            if let Some(velocity) = last.get_mut(usize::from(n.channel & 0x0F)) {
                n.velocity = *velocity.get_or_insert(n.velocity);
            }
        }
    }
}

/// Export MIDI clips as a format-1 SMF. `only` limits the file to those tracks.
pub fn export_midi(e: &Engine, only: Option<&[TrackId]>) -> Result<Vec<u8>> {
    let s = e.session();
    let mut smf = soundcraft_midi::Smf {
        format: 1,
        tracks: Vec::new(),
        tempos: s.tempo.tempos().iter().map(|t| (t.tick, t.bpm)).collect(),
        meters: s.tempo.meters().iter().map(|m| (m.tick, u8::try_from(m.numerator).unwrap_or(4), u8::try_from(m.denominator).unwrap_or(4))).collect(),
        markers: s.markers.iter().map(|m| (s.tempo.samples_to_ticks(m.start, s.sample_rate), m.name.clone())).collect(),
        key_sigs: Vec::new(),
    };
    let chosen: Vec<_> = s.tracks.iter().filter(|t| t.kind.is_midi() && only.is_none_or(|ids| ids.contains(&t.id))).collect();
    if only.is_some() && chosen.is_empty() {
        return Err(EngineError::BadParams("file.export_midi".into(), "none of the requested tracks hold MIDI".into()));
    }
    for t in chosen {
        let mut seq = soundcraft_midi::Sequence::default();
        let mut notes = Vec::new();
        let mut end = 0;
        // A muted clip isn't heard, so it isn't in the file, as in the score export.
        for c in t.clips().iter().filter(|c| !c.muted) {
            if let ClipContent::Midi { sequence } = &c.content {
                let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
                // Only what plays: notes starting inside the clip (which ring on after it), and the
                // controllers and SysEx inside it.
                let clip_end = s.tempo.samples_to_ticks(c.end(), s.sample_rate);
                for event in sequence.sysex.iter().filter(|event| event.tick.saturating_add(base) < clip_end) {
                    let mut event = event.clone();
                    event.tick = event.tick.saturating_add(base);
                    seq.sysex.push(event);
                }
                let last = crate::io::last_ring_tick(s, c);
                for n in sequence.notes.iter().filter(|n| n.start.saturating_add(base) < clip_end) {
                    let mut n = *n;
                    n.start = n.start.saturating_add(base);
                    // No longer than the time between two events of a MIDI file can be.
                    n.length = n.length.min(last.saturating_sub(n.start)).clamp(1, 0x0FFF_FFFF);
                    notes.push(crate::edit::ClipNote { note: n, clip: c.id, clip_end, muted: c.muted });
                }
                for ev in sequence.ctrls.iter().filter(|ev| ev.tick.saturating_add(base) < clip_end) {
                    let mut ev = *ev;
                    ev.tick = ev.tick.saturating_add(base);
                    seq.ctrls.push(ev);
                }
                end = end.max(clip_end);
            }
        }
        crate::edit::end_overlong_notes(&mut notes);
        seq.notes = notes.into_iter().map(|n| n.note).collect();
        release_sustain(&mut seq.ctrls, end);
        crate::cmd::sort_edited_notes(&mut seq);
        play_as_the_last(&mut seq.notes);
        smf.tracks.push(soundcraft_midi::SmfTrack { name: t.name.clone(), sequence: seq });
    }
    soundcraft_midi::write_smf(&smf).map_err(|err| EngineError::Io(err.to_string()))
}
