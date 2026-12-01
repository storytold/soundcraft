//! Compile editable .muz into ordinary instrument tracks. The command boundary is one undo step.
mod score;
mod voicing;

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use score::{Score, Voice};
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{ChannelFormat, Clip, ClipContent, ClipId, Insert, MuzSource, Session, Track, TrackKind};
use soundcraft_time::{MAX_POSITION, SampleRate, TICKS_PER_QUARTER, TempoMap};

const APPLY: &str = "muz.apply";
const READ: &str = "muz.read";
const CHECK: &str = "muz.check";
const AUDITION_INSTRUMENT: &str = "subtractive_synth";
pub const MAX_MUZ_SOURCE_BYTES: usize = MuzSource::MAX_BYTES;
const MAX_STORED_PER_APPLY: usize = 4 * 1024 * 1024;

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "muz.check", "Check muz Score", [], None, "{source}: validate without changing the session; durations use 960 ticks per quarter", always, check),
        cmd!(query "muz.read", "Read muz Source", [], None, "{clip}: original editable .muz, its voice and session revision", always, read),
        cmd!(
            "muz.apply",
            "Apply muz Score",
            [],
            None,
            "{source, at_tick?:0} creates instrument tracks; {source,clip,revision,voice?} replaces only that clip's notes",
            always,
            apply
        ),
    ]
}

fn fields(cmd: &str, params: &Value, allowed: &[&str]) -> Result<()> {
    let object = params.as_object().ok_or_else(|| bad(cmd, "expected a JSON object"))?;
    if let Some(key) = object.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(bad(cmd, format!("unknown field: {key}")));
    }
    Ok(())
}

fn compile<'a>(id: &str, p: &'a Value) -> Result<(&'a str, Score)> {
    let src = p.get("source").and_then(Value::as_str).ok_or_else(|| bad(id, "source must contain editable .muz text"))?;
    if src.len() > MAX_MUZ_SOURCE_BYTES {
        return Err(bad(id, "source exceeds 64 KiB"));
    }
    let score = score::compile(src).map_err(|message| bad(id, message))?;
    Ok((src, score))
}

fn check(_: &mut Engine, p: &Value) -> Result<Value> {
    fields(CHECK, p, &["source"])?;
    let (_, score) = compile(CHECK, p)?;
    let tracks: Vec<_> = score
        .tracks
        .iter()
        .map(|v| {
            json!({"voice":v.name,"notes":v.notes.len(),"span_ticks":v.span,
        "score_preset":v.preset,"native_voicing":voicing::resolve(&v.preset).name})
        })
        .collect();
    Ok(
        json!({"valid":true,"ppq":TICKS_PER_QUARTER,"tempo":score.tempo,"meter":score.meter,"tracks":tracks,"new_track_instrument":AUDITION_INSTRUMENT}),
    )
}

fn source_record(name: &str, src: &str) -> MuzSource {
    MuzSource { voice: name.to_owned(), source: src.to_owned() }
}

fn track_clip<'a>(s: &'a Session, clip: ClipId, cmd: &str) -> Result<(&'a Track, &'a Clip)> {
    let (tid, c) = s.find_clip(clip).ok_or_else(|| bad(cmd, "clip not found on an active playlist"))?;
    let tr = s.track(tid).ok_or_else(|| bad(cmd, "track not found"))?;
    if !matches!(c.content, ClipContent::Midi { .. }) {
        return Err(bad(cmd, "a MIDI clip is required"));
    }
    Ok((tr, c))
}

fn read(e: &mut Engine, p: &Value) -> Result<Value> {
    fields(READ, p, &["clip"])?;
    let id = clip_id(p, READ)?;
    let (tr, c) = track_clip(e.session(), id, READ)?;
    let record = c.muz_source.as_deref().ok_or_else(|| bad(READ, "this clip has no .muz source"))?;
    let ClipContent::Midi { sequence } = &c.content else { return Err(bad(READ, "a MIDI clip is required")) };
    // A piano-roll edit doesn't rewrite authored expressions. Tell the caller when the two differ.
    let notes_match = score::compile(&record.source)
        .ok()
        .and_then(|score| score.tracks.iter().find(|v| v.name == record.voice).map(|v| notes(v) == sequence.notes))
        .unwrap_or(false);
    let s = e.session();
    let start_tick = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let end_tick = s.tempo.samples_to_ticks(c.end(), s.sample_rate);
    Ok(json!({"track":tr.id,"clip":id,"source":record.source,"voice":record.voice,"revision":e.revision,
        "start_tick":start_tick,"span_ticks":end_tick.saturating_sub(start_tick),"notes_match_source":notes_match}))
}

fn notes(v: &Voice) -> Vec<Note> {
    let mut notes: Vec<_> = v
        .notes
        .iter()
        .map(|n| Note { start: n.tick, length: n.duration, pitch: n.pitch, velocity: n.velocity, channel: 0, release_velocity: 64 })
        .collect();
    notes.sort_by_key(|n| (n.start, n.pitch, n.channel, n.length, n.velocity));
    notes
}

fn conductor(s: &Session, score: &Score, start: i64, end: i64) -> Result<TempoMap> {
    let mut map = s.tempo.clone();
    if start == 0
        && s.tracks.is_empty()
        && s.markers.is_empty()
        && s.sources.is_empty()
        && s.videos.is_empty()
        && s.key_signatures.is_empty()
        && map == TempoMap::default()
    {
        if let Some(bpm) = score.tempo {
            map.set_tempo(0, bpm).map_err(|err| bad(APPLY, err.to_string()))?;
        }
        if let Some((n, d)) = score.meter {
            map.set_meter(0, n.into(), d.into()).map_err(|err| bad(APPLY, err.to_string()))?;
        }
    } else {
        if let Some(bpm) = score.tempo {
            let differs = |v: f64| (v - bpm).abs() > 1e-8;
            if differs(map.tempo_at_tick(start)) || map.tempos().iter().any(|ev| start < ev.tick && ev.tick < end && differs(ev.bpm)) {
                return Err(bad(APPLY, "tempo differs from the existing session; omit the source tempo to follow the session"));
            }
        }
        if let Some((n, d)) = score.meter {
            let matches = |ev: soundcraft_time::MeterEvent| (ev.numerator, ev.denominator) == (u32::from(n), u32::from(d));
            if !matches(map.meter_at_tick(start)) || map.meters().iter().any(|ev| start < ev.tick && ev.tick < end && !matches(*ev)) {
                return Err(bad(APPLY, "meter differs from the existing session; omit the source meter to follow the session"));
            }
        }
    }
    Ok(map)
}

fn end_tick(start: i64, span: i64) -> Result<i64> {
    start.checked_add(span).filter(|end| start >= 0 && span > 0 && *end <= MAX_POSITION).ok_or_else(|| bad(APPLY, "score outside the timeline"))
}

fn sample_at(map: &TempoMap, rate: SampleRate, tick: i64) -> Result<i64> {
    let samples = map.tick_to_samples(tick, rate);
    if !(0..MAX_POSITION).contains(&samples) || map.samples_to_ticks(samples, rate) != tick {
        return Err(bad(APPLY, "position is outside the representable session timeline"));
    }
    Ok(samples)
}

fn apply(e: &mut Engine, p: &Value) -> Result<Value> {
    fields(APPLY, p, &["source", "clip", "revision", "voice", "at_tick"])?;
    if e.transport.recording {
        return Err(bad(APPLY, "stop recording before applying a score"));
    }
    let (src, score) = compile(APPLY, p)?;
    if p.get("clip").is_some() {
        if p.get("at_tick").is_some() {
            return Err(bad(APPLY, "clip and at_tick are mutually exclusive"));
        }
        if p.get("revision").and_then(Value::as_u64) != Some(e.revision) {
            return Err(bad(APPLY, "missing or stale revision; call muz.read before editing"));
        }
        return update(e, p, src, &score);
    }
    if p.get("revision").is_some() || p.get("voice").is_some() {
        return Err(bad(APPLY, "revision and voice require a target clip"));
    }
    let tick = p
        .get("at_tick")
        .map(|v| v.as_i64().filter(|n| *n >= 0).ok_or_else(|| bad(APPLY, "at_tick must be a nonnegative integer")))
        .transpose()?
        .unwrap_or(0);
    let longest = score.tracks.iter().map(|v| v.span).max().ok_or_else(|| bad(APPLY, "score has no tracks"))?;
    if score.tracks.len() > 128 || src.len().saturating_mul(score.tracks.len()) > MAX_STORED_PER_APPLY {
        return Err(bad(APPLY, "too many tracks or source too large to attach to each voice"));
    }
    let session = e.session();
    if session.next_id.max(1).checked_add(2 * score.tracks.len() as u64).is_none() {
        return Err(bad(APPLY, "session id space exhausted"));
    }
    let map = conductor(session, &score, tick, end_tick(tick, longest)?)?;
    let rate = session.sample_rate;
    let start = sample_at(&map, rate, tick)?;
    let ends = score.tracks.iter().map(|v| sample_at(&map, rate, end_tick(tick, v.span)?)).collect::<Result<Vec<_>>>()?;
    let s = e.session_mut();
    s.tempo = map;
    let mut applied = Vec::new();
    for (voice, end) in score.tracks.iter().zip(ends) {
        let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(&voice.name));
        let cid = s.new_clip_id();
        let track = s.track_mut(id).ok_or_else(|| bad(APPLY, "new track unavailable"))?;
        let audition = voicing::resolve(&voice.preset);
        track.instrument = Some(audition.instrument());
        let seq = Sequence { notes: notes(voice), ..Sequence::default() };
        let mut clip = Clip::midi(cid, &voice.name, start, end - start, seq);
        clip.muz_source = Some(source_record(&voice.name, src).into());
        track.playlist_mut().ok_or_else(|| bad(APPLY, "new playlist unavailable"))?.clips.push(clip);
        applied.push(json!({"track":id,"clip":cid,"voice":voice.name,"score_preset":voice.preset,
            "instrument":AUDITION_INSTRUMENT,"native_voicing":audition.name,"instrument_policy":"created"}));
    }
    Ok(json!({"clips":applied,"revision":e.revision}))
}

fn update(e: &mut Engine, p: &Value, src: &str, score: &Score) -> Result<Value> {
    let cid = clip_id(p, APPLY)?;
    let s = e.session();
    let (track, c) = track_clip(s, cid, APPLY)?;
    if track.frozen || c.edit_locked || c.time_locked {
        return Err(bad(APPLY, "clip or track is locked"));
    }
    let original = c.muz_source.as_deref().ok_or_else(|| bad(APPLY, "this clip has no .muz source"))?;
    let name = match p.get("voice") {
        None => original.voice.as_str(),
        Some(v) => v.as_str().ok_or_else(|| bad(APPLY, "voice must be a declared track name"))?,
    };
    let voice = score
        .tracks
        .iter()
        .find(|v| v.name == name)
        .ok_or_else(|| bad(APPLY, "voice not found in the new score; name the replacement voice explicitly"))?;
    let tick = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let stop = end_tick(tick, voice.span)?;
    let map = conductor(s, score, tick, stop)?;
    let end = sample_at(&map, s.sample_rate, stop)?;
    if c.start < 0 || end <= c.start || track.clips().iter().any(|other| other.id != cid && other.start < end && other.end() > c.start) {
        return Err(bad(APPLY, "new clip span is outside the timeline or overlaps another clip"));
    }
    let ClipContent::Midi { sequence } = &c.content else { return Err(bad(APPLY, "a MIDI clip is required")) };
    if sequence.ctrls.iter().any(|c| c.tick >= voice.span) || sequence.sysex.iter().any(|c| c.tick >= voice.span) {
        return Err(bad(APPLY, "new clip span would hide a controller or SysEx event"));
    }
    let length = end - c.start;
    if length < c.length
        && (c.gain_env.iter().any(|point| point.0 > length) || c.sync_point > length || c.fade_in.len > length || c.fade_out.len > length)
    {
        return Err(bad(APPLY, "new clip span would truncate clip automation, fades, or its sync point"));
    }
    let id = track.id;
    let instrument = track.instrument.as_ref().map(|insert| insert.plugin.clone());
    let s = e.session_mut();
    let c = s.find_clip_mut(cid).ok_or_else(|| bad(APPLY, "clip unavailable"))?;
    let ClipContent::Midi { sequence } = &mut c.content else { return Err(bad(APPLY, "a MIDI clip is required")) };
    sequence.notes = notes(voice);
    c.length = length;
    c.muz_source = Some(source_record(&voice.name, src).into());
    Ok(json!({"clips":[{"track":id,"clip":cid,"voice":voice.name,"score_preset":voice.preset,
        "instrument":instrument,"instrument_policy":"preserved"}],"revision":e.revision}))
}
