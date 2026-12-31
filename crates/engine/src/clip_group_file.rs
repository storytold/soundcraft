//! Clip group files (`.scgrp`): clips exported from a session (Clip List › Export Clip Groups)
//! and imported into another (File › Import › Clip Groups…).
//!
//! The file is JSON: clips per lane with starts relative to the group, plus the audio they play
//! as 32-bit float WAVs in a `<name> Audio/` folder next to it.

use crate::clip_effects::{ClipEffects, step_row_prefix, step_swing_key};
use crate::{Engine, EngineError, Result};
use serde::{Deserialize, Serialize};
use soundcraft_model::FileFormat;
use soundcraft_model::{Clip, ClipContent, ClipId, Session, SourceId, TrackId, TrackKind};
use soundcraft_time::{MAX_POSITION, Range, Samples};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const EXTENSION: &str = "scgrp";
const FORMAT: &str = "soundcraft.clipgroup";
/// Refuse files that would place absurd numbers of clips, tracks or audio files.
const MAX_CLIPS: usize = 10_000;

#[derive(Debug, Serialize, Deserialize)]
struct GroupFile {
    format: String,
    version: u32,
    sample_rate: u32,
    length: Samples,
    /// Clips per lane (one lane per source track), starts relative to the group start.
    lanes: Vec<Vec<Clip>>,
    /// Source id (as written) → audio file path relative to the group file.
    audio: BTreeMap<u64, String>,
    /// Clip id (as written) → what the session keeps beside the clip. Files from before this have none.
    #[serde(default)]
    beside: BTreeMap<u64, Beside>,
}

/// What a session keeps beside a clip, by its id, and the beats that a MIDI clip covers.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Beside {
    /// The Clip Effects, by the name of the setting.
    #[serde(default)]
    effects: BTreeMap<String, f64>,
    #[serde(default)]
    effects_bypassed: bool,
    /// The tempo that Conform to Tempo recorded for the clip's audio. A warped clip has none here: its audio in the file was
    /// rendered at another speed.
    #[serde(default)]
    tempo: Option<f64>,
    /// The Step Sequencer's swing, in percent.
    #[serde(default)]
    step_swing: Option<f64>,
    /// The Step Sequencer's rows with their own length and step width, as `<pitch>.<setting>`.
    #[serde(default)]
    step_rows: BTreeMap<String, f64>,
    /// Per-note and aftertouch provenance for Step Swing.
    #[serde(default)]
    step_swing_state: Option<String>,
    /// Whether its clip gain is bypassed.
    #[serde(default)]
    gain_bypassed: bool,
    /// The performance that Restore Performance goes back to.
    #[serde(default)]
    performance: Option<soundcraft_midi::Sequence>,
    /// The beats that a MIDI clip covers. Its notes count ticks, so at another tempo it needs another length to hold them.
    #[serde(default)]
    ticks: Option<Beats>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Beats {
    /// Where the clip starts and ends, in ticks from the start of the group.
    start: f64,
    end: f64,
    /// Its events before this tick are heard. They count from the whole tick nearest its start, so this can be a part of a
    /// tick more or less than its length.
    heard: f64,
}

impl Beats {
    fn of(s: &Session, c: &Clip, origin: Samples) -> Beats {
        let tick = |at| s.tempo.samples_to_ticks_f(at, s.sample_rate);
        let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        let mut heard = tick(c.end()) - base as f64;
        // A tick falls between samples and plays on the nearest one, so the end can be just past a tick that isn't heard, or
        // just before one that is. At a slower tempo that would grow to whole samples.
        let near = heard.round();
        let plays = s.tempo.tick_to_samples(base.saturating_add(near as i64), s.sample_rate) < c.end();
        if plays && heard <= near {
            heard = near + 0.001;
        } else if !plays && heard > near {
            heard = near;
        }
        Beats { start: tick(c.start) - tick(origin), end: tick(c.end()) - tick(origin), heard }
    }

    /// From a file, so any number can be there.
    fn is_sound(&self) -> bool {
        self.start >= 0.0 && self.start < self.end && self.end <= MAX_POSITION as f64 && (self.heard - (self.end - self.start)).abs() <= 1.0
    }
}

impl Beside {
    /// What `s` keeps beside `c`, which is in a group that starts at `origin`.
    fn of(s: &Session, c: &Clip, origin: Samples) -> Beside {
        let prefix = format!("clip_fx.{}.", c.id.0);
        let effects = s.edit.values.range(prefix.clone()..).map_while(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value)));
        let warped = s.edit.values.contains_key(&format!("elastic.{}.src", c.id.0));
        Beside {
            effects: effects.collect(),
            effects_bypassed: s.edit.flag(&format!("clip_fx.bypass.{}", c.id.0)),
            tempo: s.edit.values.get(&format!("clip.bpm.{}", c.id.0)).copied().filter(|_| !warped),
            step_swing: s.edit.values.get(&step_swing_key(c.id)).copied(),
            step_rows: ClipEffects::of(s, c.id).step_rows.into_iter().collect(),
            step_swing_state: crate::clip_effects::raw_swing_state(s, c.id),
            gain_bypassed: soundcraft_mix::clip_gain_bypassed(s, c.id),
            performance: s.midi_originals.get(&c.id.0).cloned(),
            ticks: matches!(c.content, ClipContent::Midi { .. }).then(|| Beats::of(s, c, origin)),
        }
    }

    /// Puts it beside `c` in `s`.
    fn give(self, s: &mut Session, c: &Clip) {
        let clip = c.id;
        // From a file, so it gets the bounds that `clip.effects_set` puts on a value, and only the settings that the mixer
        // reads, which it visits at every block that plays the clip.
        let known = effect_settings();
        let usable = self.effects.into_iter().filter(|(setting, value)| value.is_finite() && known.contains(setting));
        let capped = |setting: &str, value: f64| match setting {
            "gain" => value.clamp(f64::from(soundcraft_dsp::MIN_DB), f64::from(soundcraft_mix::CLIP_FX_MAX_GAIN_DB)),
            _ => value,
        };
        s.edit.values.extend(usable.map(|(setting, value)| (format!("clip_fx.{}.{setting}", clip.0), capped(&setting, value))));
        if self.effects_bypassed {
            s.edit.set_flag(&format!("clip_fx.bypass.{}", clip.0), true);
        }
        if let Some(bpm) = self.tempo.filter(|bpm| c.is_audio() && bpm.is_normal() && *bpm > 0.0) {
            s.edit.values.insert(format!("clip.bpm.{}", clip.0), bpm);
        }
        if let Some(swing) = self.step_swing.filter(|v| (0.0..=100.0).contains(v)) {
            s.edit.values.insert(step_swing_key(clip), swing);
        }
        // Only names of row settings; their values are checked where the rows are read.
        let of_a_row = |setting: &str| {
            setting.split_once('.').is_some_and(|(pitch, name)| {
                pitch.parse().is_ok_and(|p: u8| p < 128 && p.to_string() == pitch) && matches!(name, "length" | "size" | "filled")
            })
        };
        let rows = self.step_rows.into_iter().filter(|(setting, _)| of_a_row(setting));
        s.edit.values.extend(rows.map(|(setting, value)| (format!("{}{setting}", step_row_prefix(clip)), value)));
        if let Some(state) = self.step_swing_state.and_then(|raw| crate::clip_effects::SwingState::decode(&raw)) {
            crate::clip_effects::set_swing_state(s, clip, &state);
        }
        if self.gain_bypassed {
            crate::clip_effects::bypass_gain(s, clip, true);
        }
        if let Some(sequence) = self.performance {
            // From a file, so it gets the same bounds as the notes of a clip.
            let mut held = Clip { content: ClipContent::Midi { sequence }, ..c.clone() };
            held.sanitize();
            if let ClipContent::Midi { sequence } = held.content {
                s.midi_originals.insert(clip.0, sequence);
            }
        }
    }
}

/// The settings of Clip Effects that the mixer reads: the gain, and the parameters of the EQ and the compressor.
fn effect_settings() -> BTreeSet<String> {
    let params = |module: &str, prefix: &'static str| {
        soundcraft_dsp::plugin_info(module)
            .into_iter()
            .flat_map(|info| info.params.iter())
            .map(move |p| format!("{prefix}{}", p.id))
            .collect::<Vec<_>>()
    };
    let mut known: BTreeSet<String> = params("eq_7band", "eq.").into_iter().chain(params("compressor", "comp.")).collect();
    known.insert("gain".into());
    known
}

/// What limits a MIDI clip of a group that comes in at another tempo.
#[derive(Clone, Copy)]
enum Fit {
    /// It goes to its beats. When the next clip `touches` its end, it still ends where that one starts.
    Beats { touches: bool },
    /// It keeps the time it starts at and grows no further than here, so it doesn't run into the next one.
    Until(Samples),
}

/// Gives a MIDI clip of a group at `at` the length its `beats` have here, so the same events are heard, as far as `fit`
/// lets it. Nothing moves at the same tempo. `delay` is the track's MIDI delay in ticks. Returns whether notes at its end
/// are no longer heard.
fn on_its_beats(c: &mut Clip, beats: Beats, at: Samples, fit: Fit, delay: i64, s: &Session) -> bool {
    if !beats.is_sound() {
        return false;
    }
    let origin = s.tempo.samples_to_ticks_f(at, s.sample_rate);
    let place = |tick: f64| {
        let whole = tick.floor();
        let [before, after] = [0, 1].map(|n| s.tempo.tick_to_samples((whole as i64).saturating_add(n), s.sample_rate));
        soundcraft_time::to_samples(before as f64 + (tick - whole) * after.saturating_sub(before) as f64)
    };
    let (start, on_beat, limit) = match fit {
        Fit::Beats { touches } => {
            let end = place(origin + beats.end);
            (place(origin + beats.start), end, if touches { end } else { Samples::MAX })
        }
        Fit::Until(room) => (c.start, place(s.tempo.samples_to_ticks_f(c.start, s.sample_rate) + beats.end - beats.start), room),
    };
    // Rounding alone can make a sample of difference.
    if start.abs_diff(c.start) <= 1 && on_beat.abs_diff(c.end()) <= 1 {
        return false;
    }
    // Playback counts the events from here.
    let base = s.tempo.samples_to_ticks(start, s.sample_rate);
    let plays_at = |tick: i64| s.tempo.tick_to_samples(base.saturating_add(tick), s.sample_rate);
    let whole = beats.heard.floor();
    let [before, after] = [0, 1].map(|n| plays_at(whole as i64 + n));
    // Rounded up, so a tick just before the end is still inside the clip.
    let part = ((beats.heard - whole) * after.saturating_sub(before) as f64).ceil();
    let exact = before.saturating_add(soundcraft_time::to_samples(part));
    // On its beat, the end still touches the next clip, and the copies of a loop stay alike. That can be a part of a tick
    // off from `exact`, which only matters to an event in between.
    let ClipContent::Midi { sequence } = &c.content else { return false };
    let mut events = sequence.notes.iter().map(|n| n.start).chain(sequence.ctrls.iter().map(|e| e.tick)).chain(sequence.sysex.iter().map(|e| e.tick));
    let uncut = if events.any(|tick| (exact.min(on_beat)..exact.max(on_beat)).contains(&plays_at(soundcraft_mix::delayed_tick(tick, delay)))) {
        exact
    } else {
        on_beat
    };
    let end = uncut.min(limit);
    let was = c.length.max(1);
    (c.start, c.length) = (start, end.saturating_sub(start).max(1));
    let scale = c.length as f64 / was as f64;
    let scaled = |x: Samples| soundcraft_time::to_samples(x as f64 * scale);
    for x in [&mut c.fade_in.len, &mut c.fade_out.len, &mut c.sync_point] {
        *x = scaled(*x);
    }
    let mut free = Samples::MIN;
    for (x, _) in &mut c.gain_env {
        *x = scaled(*x).max(free);
        free = x.saturating_add(1);
    }
    let ClipContent::Midi { sequence } = &c.content else { return false };
    // Even on its beats, a clip can give up a part of a tick to the one it touches.
    sequence.notes.iter().any(|n| (end..uncut).contains(&plays_at(soundcraft_mix::delayed_tick(n.start, delay))))
}

/// Write the clips `ids` (grouped by track) to `path`. Returns the number of clips written.
pub fn export(e: &Engine, ids: &[ClipId], path: &str) -> Result<usize> {
    let p = with_extension(path);
    // First, so a refused group file leaves nothing behind and is refused whatever else is wrong.
    crate::io::check_export_target(&p.to_string_lossy())?;
    let s = e.session();
    let mut lanes: Vec<(usize, Vec<Clip>)> = Vec::new();
    for id in ids {
        let Some((t, c)) = s.find_clip(*id) else { continue };
        // The group would come in without this clip.
        crate::io::refuse_missing_clip(s, "file.export_clip_groups", c)?;
        let ti = s.tracks.iter().position(|x| x.id == t).unwrap_or(0);
        match lanes.iter_mut().find(|(i, _)| *i == ti) {
            Some((_, v)) => v.push(c.clone()),
            None => lanes.push((ti, vec![c.clone()])),
        }
    }
    let clips: Vec<&Clip> = lanes.iter().flat_map(|(_, v)| v.iter()).collect();
    let (Some(start), Some(end)) = (clips.iter().map(|c| c.start).min(), clips.iter().map(|c| c.start.saturating_add(c.length)).max()) else {
        return Err(EngineError::BadParams("file.export_clip_groups".into(), "no clips to export".into()));
    };
    let n = clips.len();
    lanes.sort_by_key(|(i, _)| *i);
    let stem = p.file_stem().and_then(std::ffi::OsStr::to_str).unwrap_or("Clip Group").to_string();
    let audio_dir_name = crate::io::with_ending(&crate::io::sanitize_name(&stem), " Audio");
    let audio_dir = p.with_file_name(&audio_dir_name);
    let (mut audio, mut beside) = (BTreeMap::new(), BTreeMap::new());
    let mut out_lanes = Vec::new();
    for (_, v) in lanes {
        let mut lane = Vec::new();
        for mut c in v {
            beside.insert(c.id.0, Beside::of(s, &c, start));
            c.start -= start;
            if let ClipContent::Audio { source, .. } = c.content
                && let std::collections::btree_map::Entry::Vacant(slot) = audio.entry(source.0)
                && let (Some(buf), Some(src)) = (s.pool.get(source), s.sources.iter().find(|x| x.id == source))
            {
                let stem = format!("{}_{}", crate::io::sanitize_name(&src.name), source.0);
                crate::io::make_dir(&audio_dir)?;
                let buf = soundcraft_mix::whole(buf).map_err(EngineError::Io)?;
                // As a session's audio is saved, never over other audio: another group's can be here, from a session
                // whose source has the same name and id.
                let (name, _) = crate::io::store_wav(&audio_dir, &stem, &buf.buffer, &|_| false, &mut |_, _| ())?;
                slot.insert(format!("{audio_dir_name}/{name}"));
            }
            lane.push(c);
        }
        out_lanes.push(lane);
    }
    let file = GroupFile { format: FORMAT.into(), version: 1, sample_rate: s.sample_rate.hz(), length: end - start, lanes: out_lanes, audio, beside };
    let text = serde_json::to_string_pretty(&file).map_err(|err| EngineError::Io(err.to_string()))?;
    crate::io::write_file(&p.to_string_lossy(), text.as_bytes())?;
    Ok(n)
}

fn decode_group_audio(
    audio_entries: &BTreeMap<u64, String>,
    dir: &Path,
    rate: u32,
    quality: crate::SrcQuality,
    mut held: crate::io::DecodedAudioUse,
    cmd_id: &str,
) -> Result<(Vec<(String, craft_audio::AudioBuffer)>, BTreeMap<u64, usize>)> {
    let (mut decoded, mut index, mut file_of) = (Vec::new(), BTreeMap::new(), BTreeMap::new());
    // The folder as the file system knows it, so a link among the group's files can't lead out.
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let root = crate::io::canonical_path(dir)?;
    for (old, rel) in audio_entries {
        let full = dir.join(rel);
        let escapes = |rel: &str| EngineError::BadParams(cmd_id.into(), format!("audio path escapes the group folder: {rel}"));
        if !full.starts_with(dir)
            || Path::new(rel)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_)))
        {
            return Err(escapes(rel));
        }
        let key = crate::io::canonical_path(&full)?;
        if !key.starts_with(&root) {
            return Err(escapes(rel));
        }
        let n = match index.get(&key) {
            Some(n) => *n,
            None => {
                let bytes = crate::io::read_file_inside(&full, &root)?;
                let (_, buf) =
                    crate::io::decode_whole(&bytes, Some("wav"), held.remaining()).map_err(|err| EngineError::Io(format!("{rel}: {err}")))?;
                let (limit, why) = crate::io::limit_within(held.remaining(), crate::io::MAX_IMPORT_SAMPLES, "too large to import");
                let buf = crate::io::at_rate(buf, rate, quality, limit).map_err(|r| EngineError::Io(format!("{rel}: {}", r.message(why))))?;
                held.charge_buffer(&buf);
                decoded.push((rel.clone(), buf));
                index.insert(key, decoded.len() - 1);
                decoded.len() - 1
            }
        };
        file_of.insert(*old, n);
    }
    Ok((decoded, file_of))
}

/// Whether `lane` holds audio. A lane comes from one track, so its clips are of one kind.
fn is_audio(lane: &[Clip]) -> bool {
    lane.iter().any(|c| matches!(c.content, ClipContent::Audio { .. }))
}

/// Whether a track of this kind plays the clips of `lane`.
fn plays(kind: TrackKind, lane: &[Clip]) -> bool {
    if is_audio(lane) { kind == TrackKind::Audio } else { kind.is_midi() }
}

/// Import a clip group file at `at`: one lane per track, from the first of `tracks` that can play it down, past tracks
/// that can't (new tracks are made when the session runs out). When none of `tracks` can play it, `named` ones are
/// refused; otherwise it gets new tracks. Returns the ids of the placed clips, and how many of them had no room for all
/// their notes at this tempo.
pub fn import(e: &mut Engine, path: &str, tracks: &[TrackId], named: bool, at: Samples) -> Result<(Vec<ClipId>, usize)> {
    let id = "file.import_clip_groups";
    let read = || -> Result<GroupFile> {
        let text = crate::io::read_text(path)?;
        serde_json::from_str(&text).map_err(|err| EngineError::BadParams(id.into(), format!("not a clip group file: {err}")))
    };
    // An export that stopped partway over an old group left it cut short, which never parses, and what it held beside
    // it. A whole group is read as it is. If putting the old one back is refused (a file that may only be read), the
    // error is still the one the file itself gave.
    let mut file = match read() {
        Ok(file) => file,
        Err(unread) => {
            if crate::io::recover_interrupted_save(path).is_err() {
                return Err(unread);
            }
            read()?
        }
    };
    if file.format != FORMAT {
        return Err(EngineError::BadParams(id.into(), "not a SoundCraft clip group file".into()));
    }
    if file.lanes.iter().map(|l| l.len().max(1)).sum::<usize>() > MAX_CLIPS || file.audio.len() > MAX_CLIPS || file.beside.len() > MAX_CLIPS {
        return Err(EngineError::BadParams(id.into(), "clip group file has too many clips".into()));
    }
    // Only audio and MIDI clips are imported, so a lane that has none takes no track.
    file.lanes.retain(|lane| lane.iter().any(|c| !c.is_video()));
    let s = e.session();
    let top = file.lanes.first().map_or(&[][..], Vec::as_slice);
    let first = tracks.iter().copied().find(|t| s.track(*t).is_some_and(|t| plays(t.kind, top)));
    if named && first.is_none() && !tracks.is_empty() && !top.is_empty() {
        let why = if is_audio(top) { "audio clips go on audio tracks" } else { "MIDI clips go on MIDI and instrument tracks" };
        return Err(EngineError::BadParams(id.into(), why.into()));
    }
    let dir = Path::new(path).parent().map(Path::to_path_buf).unwrap_or_default();
    // Decode audio first so a bad file changes nothing, and each file once however many ids name it.
    let rate = e.session().sample_rate.hz();
    let (decoded, file_of) = decode_group_audio(&file.audio, &dir, rate, e.src_quality(), crate::io::DecodedAudioUse::from_session(e.session()), id)?;
    // Nothing to place (video only, or no lanes): leave the session as it is, with no sources or tracks added.
    if file.lanes.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let s = e.session_mut();
    let sources: Vec<SourceId> = decoded
        .into_iter()
        .map(|(rel, buf)| {
            let name = Path::new(&rel).file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("clip group").to_string();
            crate::io::add_source(s, &name, buf, None, FileFormat::Wav)
        })
        .collect();
    let map: BTreeMap<u64, SourceId> = file_of.into_iter().filter_map(|(old, n)| Some((old, *sources.get(n)?))).collect();
    let below: Vec<_> = s.tracks.iter().skip_while(|t| Some(t.id) != first).map(|t| (t.id, t.kind)).collect();
    // The first track a later lane may take. A lane that finds no track below gets a new one and
    // leaves this where it was, so the next lane still searches the same free tracks.
    let mut next = 0;
    let mut placed = Vec::new();
    let mut shortened = 0;
    let group_id = s.alloc();
    // Audio keeps its time at another tempo, so the MIDI that came with it does too: what started together still does.
    let with_audio = file.lanes.iter().any(|lane| is_audio(lane));
    for lane in file.lanes {
        let target = match below.iter().enumerate().skip(next).find(|(_, (_, kind))| plays(*kind, &lane)) {
            Some((i, (t, _))) => {
                next = i + 1;
                *t
            }
            None => {
                let channels = lane
                    .iter()
                    .filter_map(|c| map.get(&c.source()?.0).and_then(|n| s.pool.get(*n)))
                    .map(|a| a.buffer.num_channels())
                    .max()
                    .unwrap_or(2);
                let kind = if is_audio(&lane) { TrackKind::Audio } else { TrackKind::Midi };
                let t = s.add_track(kind, crate::io::new_track_format(usize::from(channels)), Some("Clip Group"));
                crate::no_input::assign_first_input(s, t)
            }
        };
        let target_kind = s.track(target).map(|t| t.kind);
        let delay = soundcraft_mix::rtp_delay(s, target);
        let on_bars = !with_audio && s.track(target).is_some_and(|t| t.ticks_timebase);
        let mut arrived = Vec::new();
        let mut prepared = Vec::new();
        let mut replaced = Vec::new();
        let mut lane = lane;
        crate::edit::drop_collapsed_at_rate(&mut lane, file.sample_rate, s.sample_rate.hz());
        for mut c in lane {
            if let ClipContent::Audio { source, .. } = &mut c.content {
                // A lane comes from one track; in a file edited by hand it may mix kinds, and the track plays one.
                if target_kind != Some(TrackKind::Audio) {
                    continue;
                }
                let Some(n) = map.get(&source.0) else { continue };
                *source = *n;
            } else if !matches!(c.content, ClipContent::Midi { .. }) || !target_kind.is_some_and(TrackKind::is_midi) {
                continue;
            }
            let beside = file.beside.remove(&c.id.0).unwrap_or_default();
            c.id = s.new_clip_id();
            c.start = c.start.max(0);
            let end = crate::edit::clip_at_rate(&mut c, file.sample_rate, s);
            c.start = at.saturating_add(c.start);
            arrived.push((c, at.saturating_add(end), beside));
        }
        let mut starts: Vec<Samples> = arrived.iter().map(|(c, ..)| c.start).collect();
        starts.sort_unstable();
        for (mut c, mut end, beside) in arrived {
            if let Some(beats) = beside.ticks.filter(|_| !c.is_audio()) {
                let next = starts.get(starts.partition_point(|start| *start < c.end())).copied().unwrap_or(Samples::MAX);
                let fit = if on_bars { Fit::Beats { touches: next == c.end() } } else { Fit::Until(next) };
                shortened += usize::from(on_its_beats(&mut c, beats, at, fit, delay, s));
                end = c.end();
            }
            c.group = Some(group_id);
            // The file does not hold the Auto Rename schemes of the session it came from.
            c.auto_name = None;
            c.sanitize();
            beside.give(s, &c);
            placed.push(c.id);
            replaced.push(Range::new(c.start, end.max(c.end())));
            prepared.push(c);
        }
        // Clear what was already on the track first, then add the whole lane at once, so clips of
        // the group that overlap each other (crossfades) keep their overlap.
        for range in replaced {
            crate::edit::clear_range(s, target, range, false);
        }
        if let Some(pl) = s.track_mut(target).and_then(|t| t.playlist_mut()) {
            pl.clips.extend(prepared);
            pl.sort();
        }
    }
    Ok((placed, shortened))
}

pub(crate) fn with_extension(path: &str) -> PathBuf {
    let p = PathBuf::from(path);
    if p.extension().is_none() { p.with_extension(EXTENSION) } else { p }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn export_then_import_round_trips_audio_clips() {
        let dir = std::env::temp_dir().join(format!("sc-grp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("drums.scgrp");
        let path = path.to_string_lossy().to_string();
        let mut e = crate::demo::demo_engine();
        let kick = e.session().tracks.iter().find(|t| t.name == "Kick").map(|t| t.id).unwrap();
        let ids: Vec<_> = e.session().track(kick).unwrap().clips().iter().take(2).map(|c| c.id).collect();
        let r = e.execute("file.export_clip_groups", &json!({"path": path, "clips": ids.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
        assert_eq!(r["clips"], 2);
        let before = e.session().tracks.len();
        let at = 30_000_000;
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": at, "track": "Bass"})).unwrap();
        let placed: Vec<_> = r["clips"].as_array().unwrap().iter().filter_map(serde_json::Value::as_u64).collect();
        assert_eq!(placed.len(), 2);
        let bass = e.session().tracks.iter().find(|t| t.name == "Bass").map(|t| t.id).unwrap();
        for id in &placed {
            let (t, c) = e.session().find_clip(soundcraft_model::ClipId(*id)).unwrap();
            assert_eq!(t, bass);
            assert!(c.start >= at && c.group.is_some());
            assert!(matches!(c.content, soundcraft_model::ClipContent::Audio { source, .. } if e.session().pool.contains(source)));
        }
        e.undo();
        assert_eq!(e.session().tracks.len(), before);
        assert!(e.session().find_clip(soundcraft_model::ClipId(placed[0])).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A group file written straight over the old one would be lost when the write fails. Written the
    /// way other exports are, one with a second name is refused, and what it holds stays.
    #[test]
    fn exporting_over_a_group_file_never_writes_into_the_old_one() {
        let dir = std::env::temp_dir().join(format!("sc-grp-over-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, other_name) = (dir.join("drums.scgrp"), dir.join("kept.scgrp"));
        std::fs::write(&path, "the old group").unwrap();
        std::fs::hard_link(&path, &other_name).unwrap();
        let mut e = crate::demo::demo_engine();
        let clip = e.session().tracks.iter().flat_map(|t| t.clips()).next().unwrap().id.0;
        let export = json!({"path": path, "clips": [clip], "replace": true});
        assert!(e.execute("file.export_clip_groups", &export).is_err());
        assert_eq!(std::fs::read_to_string(&other_name).unwrap(), "the old group");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "a refused export leaves no audio behind");
        std::fs::remove_file(&other_name).unwrap();
        e.execute("file.export_clip_groups", &export).unwrap();
        assert_ne!(std::fs::read_to_string(&path).unwrap(), "the old group");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Exports `clips` as a group: its folder and its path.
    fn group(e: &mut crate::Engine, name: &str, clips: &[u64]) -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("sc-grp-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("group.scgrp").to_string_lossy().to_string();
        e.execute("file.export_clip_groups", &json!({"path": path, "clips": clips})).unwrap();
        (dir, path)
    }

    /// Exports the first clip of each of `tracks` as a group: its folder and its path.
    fn group_of(e: &mut crate::Engine, name: &str, tracks: &[&str]) -> (std::path::PathBuf, String) {
        let clips: Vec<_> = tracks.iter().map(|t| e.session().track_by_name(t).unwrap().clips()[0].id.0).collect();
        group(e, name, &clips)
    }

    /// The names of the tracks that the clips of an import are on.
    fn tracks_of(e: &crate::Engine, imported: &serde_json::Value) -> Vec<String> {
        let clips = imported["clips"].as_array().unwrap().iter().map(|c| soundcraft_model::ClipId(c.as_u64().unwrap()));
        clips.map(|c| e.session().track(e.session().find_clip(c).unwrap().0).unwrap().name.clone()).collect()
    }

    #[test]
    fn a_group_gets_new_tracks_when_the_selected_track_cannot_play_it() {
        let mut e = crate::demo::demo_engine();
        let (dir, path) = group_of(&mut e, "selected", &["Kick", "Snare"]);
        let keys = e.session().track_by_name("Keys").unwrap().clone();
        e.execute("edit.select", &json!({"tracks": [keys.id.0]})).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
        assert_eq!(tracks_of(&e, &r), ["Clip Group", "Clip Group 1"]);
        assert_eq!(e.session().track(keys.id), Some(&keys));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_lanes_of_a_group_pass_over_tracks_that_cannot_play_them() {
        let mut e = crate::demo::demo_engine();
        let (dir, path) = group_of(&mut e, "between", &["Kick", "Snare"]);
        e.execute("edit.select", &json!({"tracks": ["Kick"]})).unwrap();
        e.execute("track.new", &json!({"name": "Between", "kind": "aux"})).unwrap();
        let names: Vec<_> = e.session().tracks.iter().map(|t| t.name.as_str()).take(3).collect();
        assert_eq!(names, ["Kick", "Between", "Snare"]);
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0, "track": "Kick"})).unwrap();
        assert_eq!(tracks_of(&e, &r), ["Kick", "Snare"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #3409: a lane that finds no track below gets a new one, and the lanes after it still take
    /// the free tracks that can play them.
    #[test]
    fn a_lane_with_no_track_below_leaves_the_free_tracks_to_the_next_lanes() {
        let mut e = crate::demo::demo_engine();
        let (dir, path) = group_of(&mut e, "unmatched", &["Kick", "Snare", "Keys"]);
        // Lanes audio, MIDI, audio: the export orders them by track, so swap the last two.
        let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        file["lanes"].as_array_mut().unwrap().swap(1, 2);
        std::fs::write(&path, file.to_string()).unwrap();
        // With no instrument or MIDI track left, the MIDI lane finds nothing below.
        e.execute("track.delete", &json!({"tracks": ["Keys", "Lead"]})).unwrap();
        assert!(e.session().tracks.iter().all(|t| !t.kind.is_midi()), "no track can play the MIDI lane");
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0, "track": "Kick"})).unwrap();
        assert_eq!(tracks_of(&e, &r), ["Kick", "Clip Group", "Snare"], "the last audio lane takes the next free audio track");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_group_is_refused_on_a_named_track_that_cannot_play_it() {
        let mut e = crate::demo::demo_engine();
        for (from, to, why) in [("Kick", "Keys", "audio clips go on audio tracks"), ("Keys", "Kick", "MIDI clips go on MIDI and instrument tracks")] {
            let (dir, path) = group_of(&mut e, from, &[from]);
            let before = e.session().clone();
            let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0, "track": to}));
            assert!(r.unwrap_err().to_string().contains(why));
            assert_eq!(*e.session(), before);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_lane_of_video_clips_takes_no_track() {
        let mut e = crate::demo::demo_engine();
        let s = e.session_mut();
        let movie = s.add_track(soundcraft_model::TrackKind::Video, soundcraft_model::ChannelFormat::Stereo, Some("Movie"));
        let clip = s.new_clip_id();
        crate::edit::place_clip(s, movie, soundcraft_model::Clip::video(clip, "movie", soundcraft_model::SourceId(1), 0, 0, 100));
        // Above the audio tracks, so that its lane is the first.
        let at = s.tracks.iter().position(|t| t.id == movie).unwrap();
        s.tracks[..=at].rotate_right(1);
        for (from, to) in [(&["Movie", "Kick"][..], &["Bass"][..]), (&["Movie"], &[])] {
            let (dir, path) = group_of(&mut e, "movie", from);
            let before = e.session().clone();
            let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0, "track": "Bass"})).unwrap();
            assert_eq!(tracks_of(&e, &r), to);
            assert_eq!(e.session().tracks.len(), before.tracks.len());
            // A group with nothing to place leaves the session as it was.
            if to.is_empty() {
                assert_eq!(e.session().sources.len(), before.sources.len());
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_group_with_nothing_to_place_changes_nothing() {
        let mut e = crate::demo::demo_engine();
        let s = e.session_mut();
        let movie = s.add_track(soundcraft_model::TrackKind::Video, soundcraft_model::ChannelFormat::Stereo, Some("Movie"));
        let clip = s.new_clip_id();
        crate::edit::place_clip(s, movie, soundcraft_model::Clip::video(clip, "movie", soundcraft_model::SourceId(1), 0, 0, 100));
        let (dir, path) = group_of(&mut e, "nothing", &["Movie"]);
        // The file lists audio that no clip plays, as a file edited by hand may.
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("k.wav"), craft_audio::encode(&audio, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        file["audio"] = json!({"1": "k.wav"});
        std::fs::write(&path, file.to_string()).unwrap();
        let (before, dirty, undo, selected) =
            (e.session().clone(), e.is_dirty(), e.undo_label().map(str::to_string), e.session().edit.selected_clips.clone());
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
        assert!(r["clips"].as_array().unwrap().is_empty());
        assert_eq!(*e.session(), before);
        assert_eq!((e.is_dirty(), e.undo_label().map(str::to_string)), (dirty, undo));
        assert_eq!(e.session().edit.selected_clips, selected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lane_that_mixes_audio_and_midi_places_only_what_the_track_plays() {
        let mut e = crate::demo::demo_engine();
        let (dir, path) = group_of(&mut e, "mixed", &["Kick"]);
        let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let content = json!({"Midi": {"sequence": {"notes": [], "ctrls": []}}});
        file["lanes"][0].as_array_mut().unwrap().push(json!({"id": 99, "name": "m", "start": 0, "length": 100, "content": content}));
        std::fs::write(&path, file.to_string()).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0, "track": "Bass"})).unwrap();
        assert_eq!(tracks_of(&e, &r), ["Bass"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_track_is_as_wide_as_the_widest_clip_of_its_lane() {
        let mut e = crate::Engine::default();
        let s = e.session_mut();
        let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Surround51, Some("Wide"));
        let clips = [(0, 1), (100, 6), (200, 2)].map(|(start, channels)| {
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 100]; channels] };
            let source = crate::io::add_source(s, "a", audio, None, soundcraft_model::FileFormat::Wav);
            let clip = s.new_clip_id();
            crate::edit::place_clip(s, t, soundcraft_model::Clip::audio(clip, "a", source, 0, start, 100));
            clip.0
        });
        let (dir, path) = group(&mut e, "wide", &clips);
        e.execute("edit.select", &json!({"tracks": []})).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
        assert_eq!(tracks_of(&e, &r), ["Clip Group"; 3]);
        assert_eq!(e.session().track_by_name("Clip Group").unwrap().format, soundcraft_model::ChannelFormat::Surround51);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_accepts_audio_names_with_consecutive_dots_but_not_parent_dirs() {
        let dir = std::env::temp_dir().join(format!("sc-grp-dots-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("drums.scgrp").to_string_lossy().to_string();
        let mut e = crate::demo::demo_engine();
        let kick = e.session().tracks.iter().find(|t| t.name == "Kick").map(|t| t.id).unwrap();
        let ids: Vec<_> = e.session().track(kick).unwrap().clips().iter().take(1).map(|c| c.id.0).collect();
        e.execute("file.export_clip_groups", &json!({"path": path, "clips": ids})).unwrap();
        let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for (i, rel) in file["audio"].as_object_mut().unwrap().values_mut().enumerate() {
            let old = dir.join(rel.as_str().unwrap());
            let new = format!("Wait... what_{i}.wav");
            std::fs::rename(&old, dir.join(&new)).unwrap();
            *rel = json!(new);
        }
        std::fs::write(&path, file.to_string()).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 1000, "track": "Bass"}));
        assert!(r.is_ok(), "{r:?}");
        for rel in file["audio"].as_object_mut().unwrap().values_mut() {
            *rel = json!("../escape.wav");
        }
        std::fs::write(&path, file.to_string()).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 1000, "track": "Bass"}));
        assert!(matches!(r, Err(crate::EngineError::BadParams(..))), "{r:?}");
        for rel in file["audio"].as_object_mut().unwrap().values_mut() {
            *rel = json!(dir.join("Wait... what_0.wav").to_string_lossy());
        }
        std::fs::write(&path, file.to_string()).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 1000, "track": "Bass"}));
        assert!(matches!(r, Err(crate::EngineError::BadParams(..))), "absolute paths are refused: {r:?}");
        // A link inside the folder that leads out of it is refused once resolved.
        #[cfg(unix)]
        {
            let outside = std::env::temp_dir().join(format!("sc-grp-outside-{}.wav", std::process::id()));
            std::fs::copy(dir.join("Wait... what_0.wav"), &outside).unwrap();
            std::os::unix::fs::symlink(&outside, dir.join("link.wav")).unwrap();
            for rel in file["audio"].as_object_mut().unwrap().values_mut() {
                *rel = json!("link.wav");
            }
            std::fs::write(&path, file.to_string()).unwrap();
            let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 1000, "track": "Bass"}));
            assert!(matches!(r, Err(crate::EngineError::BadParams(..))), "links out of the folder are refused: {r:?}");
            let _ = std::fs::remove_file(&outside);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Under a read root, a link in the group folder to a folder outside the root is refused the same way
    /// whether or not the file asked for exists there, so the group cannot be used to probe for names.
    #[cfg(unix)]
    #[test]
    fn links_out_of_the_read_root_are_refused_alike_for_existing_and_missing_files() {
        let base = std::env::temp_dir().join(format!("sc-grp-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (dir, outside) = (base.join("group"), base.join("outside"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let path = dir.join("drums.scgrp").to_string_lossy().to_string();
        let mut e = crate::demo::demo_engine();
        let kick = e.session().tracks.iter().find(|t| t.name == "Kick").map(|t| t.id).unwrap();
        let ids: Vec<_> = e.session().track(kick).unwrap().clips().iter().take(1).map(|c| c.id.0).collect();
        e.execute("file.export_clip_groups", &json!({"path": path, "clips": ids})).unwrap();
        let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let exported = file["audio"].as_object().unwrap().values().next().unwrap().as_str().unwrap().to_string();
        std::fs::copy(dir.join(&exported), outside.join("real.wav")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("out")).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[&dir], &[]).unwrap().unwrap();
        let mut refusals = Vec::new();
        for target in ["out/real.wav", "out/missing.wav"] {
            for rel in file["audio"].as_object_mut().unwrap().values_mut() {
                *rel = json!(target);
            }
            std::fs::write(&path, file.to_string()).unwrap();
            let r = crate::file_access::confine(Some(&roots), || {
                e.execute("file.import_clip_groups", &json!({"path": path, "at": 1000, "track": "Bass"}))
            });
            refusals.push(r.unwrap_err().to_string());
        }
        assert!(refusals[0].contains("outside the read root"), "{}", refusals[0]);
        assert_eq!(refusals[0].replace("real.wav", "X"), refusals[1].replace("missing.wav", "X"), "existing and missing names are refused alike");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn imported_clips_carry_no_auto_rename_scheme() {
        let dir = std::env::temp_dir().join(format!("sc-grp-names-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("named.scgrp").to_string_lossy().to_string();
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().clips()[0].id.0;
        e.execute("clip.auto_rename", &json!({"clips": [kick], "name": "Hit"})).unwrap();
        e.execute("file.export_clip_groups", &json!({"path": path, "clips": [kick]})).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": 30_000_000, "track": "Bass"})).unwrap();
        let placed = soundcraft_model::ClipId(r["clips"][0].as_u64().unwrap());
        assert_eq!(e.session().find_clip(placed).unwrap().1.auto_name, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn positions_in_a_group_file_are_kept_within_reach() {
        let dir = std::env::temp_dir().join(format!("sc-grp-far-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("far.scgrp");
        let note = json!({"pitch": 60, "velocity": 100, "release_velocity": 64, "channel": 0, "start": i64::MAX, "length": i64::MAX});
        let clip =
            json!({"id": 1, "name": "far", "start": i64::MAX, "length": i64::MAX, "content": {"Midi": {"sequence": {"notes": [note], "ctrls": []}}}});
        let file = json!({"format": "soundcraft.clipgroup", "version": 1, "sample_rate": 48000, "length": 1, "lanes": [[clip]], "audio": {}});
        std::fs::write(&p, file.to_string()).unwrap();
        let mut e = crate::demo::demo_engine();
        let r = e.execute("file.import_clip_groups", &json!({"path": p.to_string_lossy()})).unwrap();
        let id = soundcraft_model::ClipId(r["clips"][0].as_u64().unwrap());
        let c = e.session().find_clip(id).unwrap().1;
        assert!(c.start <= crate::cmd::MAX_POSITION && c.length <= crate::cmd::MAX_POSITION);
        e.execute("edit.select_all", &json!({})).unwrap();
        for cmd in ["edit.duplicate", "event.extract_chords"] {
            assert!(!matches!(e.execute(cmd, &json!({})), Err(crate::EngineError::Internal(..))), "{cmd}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlapping_clips_of_a_group_keep_their_overlap_on_import() {
        let dir = std::env::temp_dir().join(format!("sc-grp-overlap-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("overlap.scgrp");
        let note = json!({"pitch": 60, "velocity": 100, "release_velocity": 64, "channel": 0, "start": 0, "length": 100});
        let content = json!({"Midi": {"sequence": {"notes": [note], "ctrls": []}}});
        let a = json!({"id": 1, "name": "a", "start": 0, "length": 1000, "content": content});
        let b = json!({"id": 2, "name": "b", "start": 600, "length": 1000, "content": content});
        let file = json!({"format": "soundcraft.clipgroup", "version": 1, "sample_rate": 48000, "length": 1600, "lanes": [[a, b]], "audio": {}});
        std::fs::write(&p, file.to_string()).unwrap();
        let mut e = crate::demo::demo_engine();
        let r = e.execute("file.import_clip_groups", &json!({"path": p.to_string_lossy()})).unwrap();
        let ids: Vec<_> = r["clips"].as_array().unwrap().iter().filter_map(serde_json::Value::as_u64).collect();
        assert_eq!(ids.len(), 2);
        let spans: Vec<_> =
            ids.iter().filter_map(|id| e.session().find_clip(soundcraft_model::ClipId(*id)).map(|(_, c)| (c.start, c.length))).collect();
        // The group lands at the insertion point; its clips keep their relative positions and overlap.
        let at = spans.first().map_or(0, |s| s.0);
        assert_eq!(spans, vec![(at, 1000), (at + 600, 1000)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fades_sync_point_and_envelope_follow_the_sample_rate() {
        let dir = std::env::temp_dir().join(format!("sc-grp-rate-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("rate.scgrp");
        let mut e = crate::demo::demo_engine();
        // The file was saved at half the session rate, so every position doubles.
        let src_rate = e.session().sample_rate.hz() / 2;
        let fade = |len: i64| json!({"len": len, "shape": "Linear"});
        let clip = json!({
            "id": 1, "name": "m", "start": 0, "length": 10_000, "content": {"Midi": {"sequence": {"notes": [], "ctrls": []}}},
            "fade_in": fade(1000), "fade_out": fade(2000), "sync_point": 500, "gain_env": [[100, -6.0], [4000, 0.0]]
        });
        let file = json!({"format": "soundcraft.clipgroup", "version": 1, "sample_rate": src_rate, "length": 10_000, "lanes": [[clip]], "audio": {}});
        std::fs::write(&p, file.to_string()).unwrap();
        let r = e.execute("file.import_clip_groups", &json!({"path": p.to_string_lossy()})).unwrap();
        let c = e.session().find_clip(soundcraft_model::ClipId(r["clips"][0].as_u64().unwrap())).unwrap().1;
        assert_eq!((c.length, c.fade_in.len, c.fade_out.len, c.sync_point), (20_000, 2000, 4000, 1000));
        assert_eq!(c.gain_env.iter().map(|&(at, _)| at).collect::<Vec<_>>(), vec![200, 8000]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Imports at 0 a group with one clip, which plays a 44.1 kHz file of 16 samples from `offset` to its end.
    fn import_one(e: &mut crate::Engine, start: i64, offset: i64, params: serde_json::Value) {
        let dir = std::env::temp_dir().join(format!("sc-grp-one-{start}-{offset}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let audio = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![vec![0.25; 16]] };
        std::fs::write(dir.join("k.wav"), craft_audio::encode(&audio, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let content = json!({"Audio": {"source": 1, "offset": offset}});
        let clip = json!({"id": 1, "name": "k", "start": start, "length": 16 - offset, "content": content});
        let audio = json!({"1": "k.wav"});
        let file = json!({"format": "soundcraft.clipgroup", "version": 1, "sample_rate": 44_100, "length": 17, "lanes": [[clip]], "audio": audio});
        let path = dir.join("k.scgrp");
        std::fs::write(&path, file.to_string()).unwrap();
        let mut params = params;
        params["path"] = json!(path);
        params["at"] = json!(0);
        e.execute("file.import_clip_groups", &params).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The clip plays all 16 samples of its file from sample 1 on: with both ends rounded it would get 18 here, its file 17.
    #[test]
    fn a_clip_of_a_whole_file_fits_its_audio_at_another_sample_rate() {
        let mut e = crate::Engine::default();
        import_one(&mut e, 1, 0, json!({}));
        assert_eq!(e.execute("session.audio_health", &json!({})).unwrap()["healthy"], true);
    }

    /// The clip takes the place of 11 samples here, and its file has only 10 for it.
    #[test]
    fn nothing_of_the_old_audio_is_left_at_the_end_of_an_imported_clip_at_another_sample_rate() {
        let mut e = crate::Engine::default();
        let s = e.session_mut();
        let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("old"));
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 100]] };
        let old = crate::io::add_source(s, "old", audio, None, soundcraft_model::FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "old", old, 0, 0, 100);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        import_one(&mut e, 0, 6, json!({"track": "old"}));
        let clips = e.session().track(track).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), [(0, 10), (11, 100)]);
    }

    #[test]
    fn a_file_named_by_many_ids_becomes_one_source() {
        let dir = std::env::temp_dir().join(format!("sc-grp-shared-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
        std::fs::write(dir.join("k.wav"), craft_audio::encode(&audio, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let clip = |id: u64| json!({"id": id, "name": "k", "start": id * 1000, "length": 480, "content": {"Audio": {"source": id, "offset": 0}}});
        let audio_paths = json!({"1": "k.wav", "2": "./k.wav", "3": "k.wav"});
        let file = json!({"format": "soundcraft.clipgroup", "version": 1, "sample_rate": 48000, "length": 4000, "lanes": [[clip(1), clip(2), clip(3)]], "audio": audio_paths});
        let p = dir.join("k.scgrp");
        std::fs::write(&p, file.to_string()).unwrap();
        let mut e = crate::demo::demo_engine();
        let before = e.session().sources.len();
        let r = e.execute("file.import_clip_groups", &json!({"path": p.to_string_lossy()})).unwrap();
        assert_eq!((r["clips"].as_array().unwrap().len(), e.session().sources.len()), (3, before + 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_foreign_files_and_escaping_paths() {
        let dir = std::env::temp_dir().join(format!("sc-grp-bad-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("x.scgrp");
        std::fs::write(
            &p,
            r#"{"format":"soundcraft.clipgroup","version":1,"sample_rate":48000,"length":1,"lanes":[],"audio":{"1":"../../etc/passwd"}}"#,
        )
        .unwrap();
        let mut e = crate::demo::demo_engine();
        assert!(e.execute("file.import_clip_groups", &json!({"path": p.to_string_lossy()})).is_err());
        std::fs::write(&p, "{}").unwrap();
        assert!(e.execute("file.import_clip_groups", &json!({"path": p.to_string_lossy()})).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
