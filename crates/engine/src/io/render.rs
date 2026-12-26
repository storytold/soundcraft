use super::import::add_source;
#[cfg(test)]
use super::midi::{MAX_MIDI_METERS, MAX_MIDI_TEMPOS, MAX_MIDI_TRACKS, import_midi_bytes};
use super::{AudioBuffer, Clip, ClipContent, Engine, EngineError, FileFormat, Range, Result, Samples, Session, TrackId, TrackKind};
use soundcraft_model::{AutoParam, AutomationLane, AutomationPoint, Mixer};

use soundcraft_model::SourceId;
use std::collections::HashSet;

/// Render one track and reject unreadable streamed media before replacing or exporting audio.
pub(crate) fn render_track_checked(
    s: &Session,
    track: TrackId,
    range: Range,
    label: &str,
    render: impl FnOnce(&Session, TrackId, Range) -> Vec<Vec<f32>>,
) -> Result<Vec<Vec<f32>>> {
    let before = soundcraft_mix::track_read_failures(s, track, range);
    let audio = render(s, track, range);
    if soundcraft_mix::track_read_failures(s, track, range) > before {
        return Err(EngineError::Io(format!("{label}: a streamed source could not be read")));
    }
    Ok(audio)
}

/// A plugin that put out NaN or infinity while it was rendered: the mixer silences that block and
/// leaves the plugin out of the rest.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FailedPlugin {
    pub plugin: String,
    pub track: String,
    /// The stems it is missing from, by file name (none for a bounce to one file).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Tells two of the same name apart.
    #[serde(skip)]
    pub place: (TrackId, usize),
}

/// Adds the plugins `slots` names in `s` to `failed`, each once.
pub(crate) fn note_failed_plugins(failed: &mut Vec<FailedPlugin>, s: &Session, slots: &[(TrackId, usize)]) {
    for (track, slot) in slots {
        let Some(t) = s.track(*track) else { continue };
        let insert =
            if *slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(*slot).and_then(Option::as_ref) };
        let Some(insert) = insert else { continue };
        let plugin = crate::cmd::clap::plugin_info(&insert.plugin).map_or(insert.plugin.as_str(), |p| p.name);
        let one = FailedPlugin { plugin: plugin.into(), track: t.name.clone(), files: Vec::new(), place: (*track, *slot) };
        if !failed.contains(&one) {
            failed.push(one);
        }
    }
}

/// Audio that a render had to leave out because its file is missing: a clip's, or a plugin's sample.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MissingAudio {
    pub audio: String,
    pub track: String,
    /// Tells two of the same name apart.
    #[serde(skip)]
    pub place: (TrackId, SourceId),
}

/// The missing audio of `s` that the tracks in `heard` would have played over `range`, each file once a track.
pub(crate) fn missing_audio(s: &Session, heard: &HashSet<TrackId>, range: Range) -> Vec<MissingAudio> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for t in s.tracks.iter().filter(|t| heard.contains(&t.id)) {
        // The track's notes sound its MIDI Track Offset later, so its MIDI clips are heard where that shifts them to.
        let offset = soundcraft_mix::midi_offset(s, t);
        let shifted = Range::new(range.start.saturating_sub(offset), range.end.saturating_sub(offset));
        let plays = |c: &&Clip| !c.muted && c.range().overlaps(if matches!(c.content, ClipContent::Midi { .. }) { &shifted } else { &range });
        // A plugin's sample is heard only while its track plays something; a track without a playlist is fed by others.
        let sounding = !t.kind.has_playlist() || t.clips().iter().any(|c| plays(&c));
        let samples = crate::track_plugins(t).filter(|plugin| sounding && plugin.active && !plugin.bypass).filter_map(|plugin| plugin.sample);
        let clips = t.clips().iter().filter(plays).filter_map(Clip::source);
        for source in clips.chain(samples).filter(|source| s.pool.get(*source).is_none()) {
            let place = (t.id, source);
            if seen.insert(place) {
                let audio = s.source(source).map_or_else(|| format!("source {}", source.0), |x| x.name.clone());
                out.push(MissingAudio { audio, track: t.name.clone(), place });
            }
        }
    }
    out
}

/// How many missing files a sentence names. A drive that isn't plugged in can hold hundreds.
pub const NAMED_MISSING_AUDIO: usize = 3;

/// Puts `missing` in a command's answer, by name and as a sentence in `warning` (after one already there).
pub(crate) fn report_missing_audio(reply: &mut serde_json::Value, missing: &[MissingAudio]) {
    let text = match missing {
        [] => return,
        [one] => format!("the audio file of {} on {} is missing, so this was rendered without it", one.audio, one.track),
        many => {
            let names: Vec<String> = many.iter().take(NAMED_MISSING_AUDIO).map(|m| format!("{} on {}", m.audio, m.track)).collect();
            let more = many.len().saturating_sub(NAMED_MISSING_AUDIO);
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            format!("{} audio files are missing, so this was rendered without them: {}{more}", many.len(), names.join(", "))
        }
    };
    add_warning(reply, text);
    reply["missing_audio"] = serde_json::json!(missing);
}

/// Adds `text` to the `warning` of a command's answer, after one already there.
fn add_warning(reply: &mut serde_json::Value, text: String) {
    reply["warning"] = match reply["warning"].as_str() {
        Some(other) => format!("{other}; {text}").into(),
        None => text.into(),
    };
}

/// Puts `failed` in a command's answer, by name and as a sentence in `warning` (after one already there).
pub(crate) fn report_failed_plugins(reply: &mut serde_json::Value, failed: &[FailedPlugin]) {
    let name = |f: &FailedPlugin| match f.files.as_slice() {
        [] => format!("{} on {}", f.plugin, f.track),
        files => format!("{} on {} (in {})", f.plugin, f.track, files.join(", ")),
    };
    let text = match failed {
        [] => return,
        [one] => format!("{} put out invalid audio, so the rest was rendered without it", name(one)),
        many => {
            let names: Vec<String> = many.iter().map(name).collect();
            format!("{} plugins put out invalid audio, so the rest was rendered without them: {}", many.len(), names.join(", "))
        }
    };
    add_warning(reply, text);
    reply["failed_plugins"] = serde_json::json!(failed);
}

/// Refuses `cmd` when the audio of `c` is missing. It would render as silence, and that silence would
/// stand in for the clip even once its file is back.
pub(crate) fn refuse_missing_clip(s: &Session, cmd: &str, c: &Clip) -> Result<()> {
    if c.source().is_some_and(|source| s.pool.get(source).is_none()) {
        return Err(crate::cmd::bad(cmd, format!("audio unavailable for clip `{}`", c.name)));
    }
    Ok(())
}

/// [`refuse_missing_clip`] for every clip of `track` heard in `range`.
fn refuse_missing_audio(s: &Session, cmd: &str, track: TrackId, range: Range) -> Result<()> {
    let clips = s.track(track).map_or(&[][..], |t| t.clips());
    clips.iter().filter(|c| !c.muted && c.range().overlaps(&range)).try_for_each(|c| refuse_missing_clip(s, cmd, c))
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
    refuse_missing_audio(s, cmd, t, r)?;
    let audio = render_track_checked(s, t, r, &tr.name, soundcraft_mix::render_clips)?;
    if audio.iter().any(|ch| ch.len() as i64 != len) {
        return Err(EngineError::Internal(cmd.to_string(), "consolidate rendered the wrong length".into()));
    }
    let name = format!("{}_consolidated", tr.name);
    let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
    let s = e.session_mut();
    let src = add_source(s, &name, buf, None, FileFormat::Wav);
    crate::edit::clear_range(s, t, r, false);
    let cid = s.new_clip_id();
    crate::edit::place_clip(s, t, Clip::audio(cid, name, src, 0, r.start, r.len()));
    Ok(true)
}

/// A new stereo track called `name` that plays the clips of the mono tracks `left` and `right`, one on
/// each side. Clips of the two that touch or overlap in time become one stereo clip.
pub fn merge_to_stereo(e: &mut Engine, cmd: &str, left: TrackId, right: TrackId, name: &str) -> Result<TrackId> {
    let s = e.session();
    let mut spans = Vec::new();
    for c in [left, right].into_iter().filter_map(|t| s.track(t)).flat_map(|t| t.clips()) {
        if c.muted || c.length <= 0 || c.end() <= 0 {
            continue;
        }
        refuse_missing_clip(s, cmd, c)?;
        spans.push(Range::new(c.start.max(0), c.end()));
    }
    spans.sort_by_key(|r| r.start);
    let mut joined: Vec<Range> = Vec::new();
    for r in spans {
        match joined.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => joined.push(r),
        }
    }
    let total = joined.iter().fold(0, |n: Samples, r| n.saturating_add(r.len()));
    refuse_longer(s, cmd, name, "merge", total, render_limit(2))?;
    let mut rendered = Vec::with_capacity(joined.len());
    for r in joined {
        let mut channels = Vec::with_capacity(2);
        for t in [left, right] {
            channels.extend(render_track_checked(s, t, r, name, soundcraft_mix::render_clips)?);
        }
        if channels.len() != 2 || channels.iter().any(|ch| ch.len() as i64 != r.len()) {
            return Err(EngineError::Internal(cmd.to_string(), "the merge rendered the wrong length".into()));
        }
        rendered.push((r, channels));
    }
    let s = e.session_mut();
    let track = s.add_track(TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some(name));
    crate::no_input::assign_first_input(s, track);
    let many = rendered.len() > 1;
    for (i, (r, channels)) in rendered.into_iter().enumerate() {
        let clip_name = if many { format!("{name}-{:02}", i + 1) } else { name.to_owned() };
        let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels };
        let source = add_source(s, &format!("{clip_name}.wav"), buf, None, FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, track, Clip::audio(id, clip_name, source, 0, r.start, r.len()));
    }
    Ok(track)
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

/// Render clip gain into a new source and reset the clip's gain. With `effects` the clip's effects go into it too, for
/// the caller to take off the clip; without, they stay on the clip alone, so they are not heard twice.
pub fn render_clip_gain(e: &mut Engine, cmd: &str, id: soundcraft_model::ClipId, effects: bool) -> Result<bool> {
    let s = e.session();
    let Some((t, c)) = s.find_clip(id).map(|(t, c)| (t, c.clone())) else { return Ok(false) };
    if !c.is_audio() {
        return Ok(false);
    }
    refuse_longer(s, cmd, &c.name, "render", c.length, render_limit(s.track(t).map_or(1, |x| x.channels())))?;
    refuse_missing_clip(s, cmd, &c)?;
    let mut c2 = c.clone();
    // The clip stays muted, but its audio must not become silence.
    c2.muted = false;
    c2.fade_in = Default::default();
    c2.fade_out = Default::default();
    let mut tmp = s.clone();
    if let Some(pl) = tmp.track_mut(t).and_then(|x| x.playlist_mut()) {
        pl.clips = vec![c2];
    }
    if !effects {
        tmp.edit.set_flag(&format!("clip_fx.bypass.{}", id.0), true);
    }
    let audio = render_track_checked(&tmp, t, c.range(), &c.name, soundcraft_mix::render_clips)?;
    let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
    let s = e.session_mut();
    let src = add_source(s, &format!("{}_gain", c.name), buf, None, FileFormat::Wav);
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

/// Move the curve of `lane` along with the sound it acts on. Each `(from, by)` holds from sample `from` to the next one's:
/// there the lane takes the value that it had `by` samples earlier. The first is at 0. What ends up before 0 or past
/// the end of the timeline is cut off there, so that no two points come to the same time.
fn move_curve(lane: &mut AutomationLane, moves: &[(Samples, Samples)]) {
    let points = &lane.points;
    // A lane that the mixer can't read in order stays as it is.
    if moves.iter().all(|&(_, by)| by == 0)
        || points.is_empty()
        || points.iter().any(|p| !p.value.is_finite())
        || points.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.at > b.at))
    {
        return;
    }
    let mut moved = Vec::with_capacity(points.len());
    for (i, &(from, by)) in moves.iter().enumerate() {
        let next = moves.get(i + 1).map(|&(next, _)| next);
        let last = next.map_or(soundcraft_time::MAX_POSITION, |next| next.saturating_sub(1).min(soundcraft_time::MAX_POSITION));
        if from > last {
            continue;
        }
        let to = |p: &AutomationPoint| p.at.saturating_add(by);
        let start = points.partition_point(|p| to(p) < from);
        let end = points.partition_point(|p| to(p) <= last);
        let inside = points.get(start..end).unwrap_or_default();
        let held = |at: Samples| AutomationPoint { at, value: lane.value_at(at.saturating_sub(by), 0.0) };
        // The curve is held at an edge where it jumps to another delay, or where points were cut off.
        if (i > 0 || start > 0) && inside.first().is_none_or(|p| to(p) != from) {
            moved.push(held(from));
        }
        moved.extend(inside.iter().map(|p| AutomationPoint { at: to(p), value: p.value }));
        if (next.is_some() || end < points.len()) && last > from && inside.last().is_none_or(|p| to(p) != last) {
            moved.push(held(last));
        }
    }
    lane.points = moved;
}

/// The curves of the two panners of a stereo track that place its sound as `lane`, the curve of the one panner of a mono
/// instrument, does.
fn stereo_pan_lanes(lane: &AutomationLane) -> [AutomationLane; 2] {
    let mut lanes = [0, 1].map(|side| AutomationLane { param: AutoParam::Pan(side), points: Vec::new(), ..*lane });
    let mut add = |at: Samples, pan: f32| {
        for (lane, value) in lanes.iter_mut().zip(soundcraft_mix::mono_instrument_pan(pan)) {
            lane.points.push(AutomationPoint { at, value });
        }
    };
    let mut last: Option<&AutomationPoint> = None;
    for p in &lane.points {
        // Of the two, one stands still on each side of the middle, so there is a corner where the one panner crosses it:
        // between two samples, which both keep their values.
        if let Some(from) = last.replace(p).filter(|from| from.value * p.value < 0.0) {
            let share = f64::from(from.value) / (f64::from(from.value) - f64::from(p.value));
            let at = from.at.saturating_add((p.at.saturating_sub(from.at) as f64 * share) as Samples);
            for at in [at, at.saturating_add(1)].into_iter().filter(|at| from.at < *at && *at < p.at) {
                add(at, lane.value_at(at, 0.0));
            }
        }
        add(p.at, p.value);
    }
    lanes
}

/// Commit a track's inserts into a new audio track (Track › Commit). Plugins that drop out of the
/// render are added to `failed`.
pub fn commit_track(e: &mut Engine, t: TrackId, failed: &mut Vec<FailedPlugin>) -> Result<Option<TrackId>> {
    let s = e.session();
    let Some(tr) = s.track(t) else { return Ok(None) };
    // A MIDI track with an instrument of its own sounds as an instrument track does.
    let sounds = tr.kind.is_audio_path() || (tr.kind.is_midi() && tr.instrument.is_some());
    // A track that was committed already is retired: its sound is in the new track, and its mixer (solo and VCA
    // included) would go to a silent copy that still soloes.
    if !sounds || tr.kind == TrackKind::Master || tr.inactive {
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
    // The shared renderer uses a stereo main mix for a mono track, too, and may fold it back to mono.
    // Reject requests it would truncate before rendering or replacing the source track.
    if frames > soundcraft_mix::MAX_RENDER_SAMPLES / fmt.channels().max(2) {
        return Err(too_long());
    }
    // An instrument plays in stereo on a mono track, too.
    let fmt = soundcraft_mix::strip_processing_format(tr, fmt.channels());
    let range = Range::new(0, end);
    refuse_missing_audio(s, "track.commit", t, range)?;
    // An insert that is off or bypassed isn't heard, so its sample isn't needed.
    let inserts = tr.mixer.inserts.iter().flatten().filter(|i| i.active && !i.bypass);
    if tr.instrument.iter().chain(inserts).filter_map(|i| i.sample).any(|sample| s.pool.get(sample).is_none()) {
        return Err(EngineError::BadParams("track.commit".into(), format!("a sample is unavailable for a plug-in on `{}`", tr.name)));
    }
    let mut late = Vec::new();
    let mut slots = Vec::new();
    let audio = render_track_checked(s, t, range, &tr.name, |s, t, range| {
        let render = soundcraft_mix::render_track_pre_fader(s, t, range);
        late = render.late;
        slots = render.failed;
        render.audio
    })?;
    note_failed_plugins(failed, s, &slots);
    if audio.len() != fmt.channels() || audio.iter().any(|channel| channel.len() != frames) {
        return Err(EngineError::Io("track commit did not render the complete channel format and range".into()));
    }
    let name = format!("{}.cm", tr.name);
    let (mut mixer, mut automation) = (tr.mixer.clone(), tr.automation.clone());
    automation.retain(|lane| !matches!(lane.param, AutoParam::Plugin { slot, .. } if slot != u8::MAX));
    // The mixer reads a curve where its sound comes from on the timeline (docs/send-automation.md). Where the clip is
    // late against the timeline it can't tell that any more, so the points go with the sound.
    for lane in &mut automation {
        move_curve(lane, &late);
    }
    if fmt.channels() > tr.channels() {
        mixer.pan = soundcraft_mix::mono_instrument_pan(mixer.pan.first().copied().unwrap_or(0.0)).to_vec();
        let pan = automation.iter().find(|lane| lane.param == AutoParam::Pan(0)).map(stereo_pan_lanes);
        automation.retain(|lane| !matches!(lane.param, AutoParam::Pan(_)));
        automation.extend(pan.into_iter().flatten());
    }
    let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
    let s = e.session_mut();
    let src = add_source(s, &name, buf, None, FileFormat::Wav);
    let nt = s.add_track(TrackKind::Audio, fmt, Some(&name));
    if let (Some(idx), Some(new_idx)) = (s.track_index(t), s.track_index(nt)) {
        let tr = s.tracks.remove(new_idx);
        s.tracks.insert((idx + 1).min(s.tracks.len()), tr);
    }
    let cid = s.new_clip_id();
    if let Some(ntr) = s.track_mut(nt) {
        // The new clip is the track's sound behind its inserts, so what comes before is used up. Everything from the
        // fader on goes to the new track, with its automation (the trim lane has a slot of its own).
        let Mixer { input, record_arm, input_monitor, trim_db, phase_invert, inserts, .. } = ntr.mixer.clone();
        ntr.mixer = Mixer { input, record_arm, input_monitor, trim_db, phase_invert, inserts, ..mixer };
        ntr.automation = automation;
        if let Some(pl) = ntr.playlist_mut() {
            pl.clips.push(Clip::audio(cid, name, src, 0, 0, range.len()));
        }
    }
    // What moves the other tracks of a group moves the new track in place of the old one, which is hidden now.
    for group in s.groups.iter_mut().filter(|g| g.members.contains(&t)) {
        group.members.push(nt);
    }
    if let Some(old) = s.track_mut(t) {
        old.inactive = true;
        old.hidden = true;
    }
    Ok(Some(nt))
}

/// `n` as a file name's stem. A name Windows keeps for a device (`AUX`, `CON`, `Aux.L`) gets a `_` in
/// front: a file called `AUX.wav` is refused when the session that names it is opened.
pub fn sanitize_name(n: &str) -> String {
    let s = name_part(n);
    // No longer than any other name, so it stays as it is when it is cleaned again.
    if craft_docpath::classify(&s) == craft_docpath::PathKind::Device { shortened(&format!("_{s}")) } else { s }
}

/// The name of the file for `track`'s stem of `song`, with `ending` after it. `AUX - Vocal` is an ordinary one,
/// `Aux.L - Vocal` is a device's: it gets the song in brackets, which no other song's stem has. Where the two
/// names are too long for one file name, each gets half of the room and what the other leaves of its half. A song's
/// name that is cut ends in a number made from all of it: a bounce replaces the stems it finds, which must not be
/// those of another song whose name starts the same.
pub(crate) fn stem_name(song: &str, track: &str, ending: &str) -> String {
    let whole = song;
    let (song, track) = (name_part(song), name_part(track));
    let device = craft_docpath::classify(&format!("{song} - {track}")) == craft_docpath::PathKind::Device;
    let (before, between) = if device { ("(", ") - ") } else { ("", " - ") };
    let room = LONGEST_NAME.saturating_sub(before.len() + between.len() + ending.len());
    let left = room.saturating_sub(track.len()).max(room / 2);
    // `name_part` already leaves out what comes after its limit.
    let shorter = song.chars().count() < whole.trim().trim_start_matches('.').chars().count();
    let song = if shorter || song.len() > left {
        let mark = super::name_mark(whole.as_bytes());
        format!("{}{mark}", cut(&song, left.saturating_sub(mark.len())))
    } else {
        song
    };
    let track = cut(&track, room.saturating_sub(song.len()));
    format!("{before}{song}{between}{track}{ending}")
}

/// The longest file name most file systems take: bytes on Linux, and on macOS and Windows UTF-16
/// units, which a name never has more of than bytes.
pub(super) const LONGEST_NAME: usize = 255;

/// As much of `name` as a file name has room for in front of `ending` (a number, an extension). Two names can be
/// the same once they are cut, as two that differ only in a replaced character are.
pub fn fit_name<'a>(name: &'a str, ending: &str) -> &'a str {
    cut(name, LONGEST_NAME.saturating_sub(ending.len()))
}

/// The file name of `name` and `ending`, with `name` cut to what there is room for ([`fit_name`]).
pub(crate) fn with_ending(name: &str, ending: &str) -> String {
    format!("{}{ending}", fit_name(name, ending))
}

/// What the `k`th file of one name ends in: `.wav`, `-2.wav`, `-3.wav` and so on.
pub(super) fn numbered(k: u32, ext: &str) -> String {
    if k < 2 { format!(".{ext}") } else { format!("-{k}.{ext}") }
}

/// The first `room` bytes of `name`, or less where they would end inside a character.
fn cut(name: &str, room: usize) -> &str {
    &name[..name.floor_char_boundary(room)]
}

/// The most characters [`name_part`] keeps of a name.
const MAX_NAME_PART: usize = 100;

/// `s` with no more characters than [`MAX_NAME_PART`], and no longer than a file name can be.
fn shortened(s: &str) -> String {
    fit_name(&s.chars().take(MAX_NAME_PART).collect::<String>(), "").into()
}

/// `n` as a later part of a file name (`Song - AUX.wav`), where a device's name is an ordinary word.
pub fn name_part(n: &str) -> String {
    let s: String = n.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') { c } else { '_' }).collect();
    let s = shortened(s.trim().trim_start_matches('.'));
    if s.is_empty() { "untitled".into() } else { s }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    /// Saving a preset again under the name it got updates it, also when that name is as long as one can be.
    #[test]
    fn a_long_name_like_a_devices_stays_as_it_is_when_cleaned_again() {
        let name = sanitize_name(&format!("AUX.{}", "x".repeat(200)));
        assert!(name.starts_with("_AUX."), "{name}");
        assert_eq!(sanitize_name(&name), name);
    }

    /// Songs named `AUX` and `_AUX` bounced into one folder don't take each other's stems.
    #[test]
    fn stems_of_a_song_named_like_a_device_have_names_of_their_own() {
        for song in ["AUX", "Aux.L"] {
            assert_ne!(stem_name(song, "Vocal", ".wav"), stem_name(&format!("_{song}"), "Vocal", ".wav"));
        }
        for song in ["AUX", "Aux.L", "Song"] {
            let file = stem_name(song, "NUL", ".wav");
            assert_ne!(craft_docpath::classify(&file), craft_docpath::PathKind::Device, "{file}");
        }
    }

    /// A track named for what it is, an aux, keeps its bounced audio when the session is opened again.
    #[test]
    fn audio_of_a_track_named_like_a_device_opens_again() {
        let dir = std::env::temp_dir().join(format!("soundcraft-device-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft");
        let mut s = Session::default();
        let names = ["AUX", "con", "Aux.L", "COM1", "Auxiliary"];
        for name in names {
            let audio = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.5; 480]] };
            add_source(&mut s, name, audio, None, FileFormat::Wav);
        }
        let mut e = Engine::new(s);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let missing = crate::io::open_session(&mut Engine::default(), &path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(missing, Vec::<String>::new());
        assert_eq!(sanitize_name("Auxiliary"), "Auxiliary", "only the reserved names change");
    }

    /// A file name holds 255 bytes on Linux, which is 85 kana. Each source still gets a file and plays its own audio
    /// when the session is opened again, there too, and a name the file has room for stays as it is.
    #[test]
    fn audio_with_a_name_too_long_for_a_file_opens_again() {
        let dir = std::env::temp_dir().join(format!("soundcraft-long-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song.scraft");
        let mut s = Session::default();
        // There is room for 83 kana and `.wav`, but not for a number too. The last two differ in what is cut off.
        let kana = |n: usize| "か".repeat(n);
        for (i, name) in [kana(83), kana(83), kana(100), kana(90) + "1", kana(90) + "2"].iter().enumerate() {
            let audio = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.1 * (i + 1) as f32; 480]] };
            add_source(&mut s, name, audio, None, FileFormat::Wav);
        }
        let mut e = Engine::new(s);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let mut again = Engine::default();
        let missing = crate::io::open_session(&mut again, &path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(missing, Vec::<String>::new());
        let s = again.session();
        let levels: Vec<f32> = s.sources.iter().map(|src| s.pool.get(src.id).unwrap().buffer.channels[0][0]).collect();
        assert!(levels.is_sorted_by(|a, b| a < b), "each source plays its own audio: {levels:?}");
        let files: Vec<&str> = s.sources.iter().map(|src| src.path.strip_prefix("Audio Files/").unwrap()).collect();
        assert!(files.iter().all(|f| f.len() <= 255 && f.starts_with(&kana(80))), "{files:?}");
        assert_eq!(files[0], kana(83) + ".wav");
    }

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
