//! Bounded, source-only offline Track Bounce. Never calls full-session plugin sync.

use super::{
    Block, INSTRUMENT_SLOT, LiveInput, MAX_CHANNELS, MAX_RENDER_SAMPLES, PanSpec, SlotCtx, Strip, apply_matrix_span, build_matrix, pan_pair,
    pan_segment, process_strip, source_frames, streamed, strip_channels, strip_format, sync_impulse, sync_sample,
};
use soundcraft_dsp::pan::PanLaw;
use soundcraft_model::{AutoParam, ChannelFormat, ClipContent, Route, Session, Track, TrackId, TrackKind};
use soundcraft_time::{Range, Samples};
use std::collections::HashMap;

const BLOCK: usize = 1024;

// Offline source reads run synchronously on this render thread. A failure
// in another export of the same stream must not invalidate this one.
thread_local! {
    static READ_FAILURES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn failed_read() {
    READ_FAILURES.set(READ_FAILURES.get().wrapping_add(1));
}
/// Separate cap on plugin and clip effect scratch space for a single render.
pub const MAX_BOUNCE_BYTES: usize = 512 << 20;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub volume: bool,
    pub pan: bool,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub track: TrackId,
    pub range: Range,
    pub capture_end: Samples,
    pub format: ChannelFormat,
    pub frames: usize,
    pub processing_frames: usize,
    pub memory_bytes: usize,
    pub options: Options,
}

impl Plan {
    /// Processing before the output window. A malformed/stale plan never underflows.
    pub fn preroll_frames(&self) -> usize {
        self.processing_frames.saturating_sub(self.frames)
    }
}

fn add(a: usize, b: usize) -> std::result::Result<usize, String> {
    a.checked_add(b).ok_or_else(|| "export allocation overflow".into())
}

fn mul(a: usize, b: usize) -> std::result::Result<usize, String> {
    a.checked_mul(b).ok_or_else(|| "export allocation overflow".into())
}

fn builtin(ins: &soundcraft_model::Insert, instrument: bool) -> std::result::Result<(), String> {
    let info = soundcraft_dsp::plugin_info(&ins.plugin).ok_or_else(|| format!("unsupported plugin {} (built-ins only)", ins.plugin))?;
    if info.is_instrument != instrument {
        return Err("plugin is in an unsupported instrument/effect slot".into());
    }
    if ins.params.len() > info.params.len() || ins.params.iter().any(|(k, v)| !v.is_finite() || info.param(k).is_none()) {
        return Err("unknown or nonfinite plugin parameter".into());
    }
    if matches!(ins.plugin.as_str(), "pitch_shifter" | "maximizer")
        || (ins.plugin == "compressor" && ins.params.get("lookahead").is_some_and(|v| *v != 0.0))
    {
        return Err("latency-producing inserts are not supported by source-only Track Bounce yet".into());
    }
    Ok(())
}

fn audio(s: &Session, id: soundcraft_model::SourceId, session_rate: bool) -> std::result::Result<(), String> {
    let a = s.pool.get(id).ok_or_else(|| format!("audio source {} is not loaded", id.0))?;
    let b = &a.buffer;
    if !(8_000..=768_000).contains(&b.sample_rate)
        || (session_rate && b.sample_rate != s.sample_rate.hz())
        || b.channels.is_empty()
        || b.channels.len() > MAX_CHANNELS
        || source_frames(a) == 0
        || (streamed(a).is_none() && b.channels.iter().any(|c| c.len() != b.frames()))
    {
        return Err("loaded source has an unsupported rate or channel/frame shape".into());
    }
    Ok(())
}

fn checked_midi_offset(s: &Session, t: &Track) -> std::result::Result<Samples, String> {
    let value = s.edit.values.get(&format!("midi.offset.{}", t.id.0)).copied().unwrap_or(0.0);
    let limit = s.sample_rate.samples(10.0);
    if !value.is_finite() || value < -(limit as f64) || value > limit as f64 {
        return Err("MIDI track offset must be finite and within the ten-second playback limit".into());
    }
    // The realtime scheduler uses the same sample-valued setting, truncated to whole samples.
    Ok(value as Samples)
}

/// Last audible source edge, in the same timeline coordinates as realtime note scheduling.
pub fn source_end(s: &Session, t: &Track) -> std::result::Result<Samples, String> {
    validate_metadata(s, t)?;
    let offset = if t.kind == TrackKind::Instrument { checked_midi_offset(s, t)? } else { 0 };
    let mut end = 0;
    for c in t.clips().iter().filter(|c| !c.muted) {
        let ce = c.start.checked_add(c.length).filter(|_| c.start >= 0 && c.length > 0).ok_or_else(|| "invalid source clip range".to_string())?;
        if t.kind == TrackKind::Instrument {
            if let ClipContent::Midi { sequence } = &c.content {
                let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
                let duration = s.edit.value(&format!("rtp.{}.duration", t.id.0), 100.0).clamp(1.0, 1000.0) / 100.0;
                let delay = s.edit.value(&format!("rtp.{}.delay", t.id.0), 0.0).clamp(-1e7, 1e7) as i64;
                for n in &sequence.notes {
                    let on = base.saturating_add(n.start.saturating_add(delay).max(0));
                    let off = on.saturating_add(((n.length as f64 * duration) as i64).max(1));
                    if s.tempo.tick_to_samples(on, s.sample_rate) < ce {
                        let edge = s.tempo.tick_to_samples(off, s.sample_rate).min(ce);
                        end = end.max(edge.checked_add(offset).ok_or_else(|| "MIDI source end overflow".to_string())?);
                    }
                }
            }
        } else {
            end = end.max(ce);
        }
    }
    Ok(end)
}

/// Bound metadata scanned or copied by the offline renderer before source-end calculation.
pub fn validate_metadata(s: &Session, t: &Track) -> std::result::Result<(), String> {
    if t.mixer.inserts.len() > soundcraft_model::INSERT_SLOTS || t.automation.len() > 1024 || t.clips().len() > 10_000 {
        return Err("source has too many inserts, lanes or clips for bounded Track Bounce".into());
    }
    if !t.mixer.trim_db.is_finite()
        || !t.mixer.volume_db.is_finite()
        || t.mixer.pan.len() > MAX_CHANNELS
        || t.mixer.pan.iter().any(|x| !x.is_finite())
        || t.mixer.surround.as_ref().is_some_and(|x| ![x.x, x.y, x.z, x.divergence, x.center, x.lfe_db].iter().all(|v| v.is_finite()))
    {
        return Err("nonfinite source gain/pan metadata".into());
    }
    let mut notes = 0usize;
    let mut envelope_points = 0usize;
    for c in t.clips() {
        envelope_points = add(envelope_points, c.gain_env.len())?;
        if envelope_points > 100_000
            || !c.gain_db.is_finite()
            || c.fade_in.len < 0
            || c.fade_out.len < 0
            || c.gain_env.iter().any(|(at, value)| *at < 0 || *at > c.length || !value.is_finite())
            || c.gain_env.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.0 >= b.0))
        {
            return Err("invalid or unbounded clip gain/fade metadata".into());
        }
        if let ClipContent::Midi { sequence } = &c.content {
            notes = add(notes, sequence.notes.len())?;
            if notes > 100_000 {
                return Err("MIDI note metadata exceeds the bounded export limit".into());
            }
            if !sequence.ctrls.is_empty() {
                return Err("MIDI controller events are not rendered by this Instrument bounce subset".into());
            }
        }
    }
    for track in std::iter::once(t).chain(t.mixer.vca.and_then(|v| s.tracks.iter().find(|x| x.id.0 == v && x.kind == TrackKind::Vca))) {
        if !track.mixer.volume_db.is_finite() || track.automation.len() > 1024 {
            return Err("invalid VCA/source automation metadata".into());
        }
        let mut points = 0usize;
        for lane in &track.automation {
            points = add(points, lane.points.len())?;
            if points > 100_000 {
                return Err("too many automation points for bounded Track Bounce".into());
            }
            if lane.points.iter().any(|p| p.at < 0 || !p.value.is_finite())
                || lane.points.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.at >= b.at))
                || matches!(&lane.param, AutoParam::Plugin { param, .. } if param.len() > 128)
            {
                return Err("invalid or unbounded automation metadata".into());
            }
        }
    }
    let tempos = s.tempo.tempos();
    if tempos.len() > 1024
        || tempos.first().is_none_or(|x| x.tick != 0)
        || tempos.iter().any(|x| x.tick < 0 || !x.bpm.is_finite() || !(5.0..=1000.0).contains(&x.bpm))
        || tempos.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.tick >= b.tick))
    {
        return Err("unsupported tempo-map metadata".into());
    }
    for key in ["velocity", "transpose", "duration", "delay"] {
        if s.edit.values.get(&format!("rtp.{}.{key}", t.id.0)).is_some_and(|value| !value.is_finite()) {
            return Err("nonfinite MIDI real-time property".into());
        }
    }
    Ok(())
}

/// Pure metadata preflight. No plugin creation, source copy, render or filesystem action.
pub fn plan(s: &Session, id: TrackId, range: Range, capture_end: Samples, options: Options) -> std::result::Result<Plan, String> {
    let t = s.track(id).ok_or_else(|| "unknown track".to_string())?;
    if !matches!(t.kind, TrackKind::Audio | TrackKind::Instrument) {
        return Err("Track Bounce currently supports Audio and built-in Instrument tracks; Aux/Master/MIDI/Folder/VCA are unsupported".into());
    }
    if t.inactive || t.mixer.record_arm || t.mixer.input_monitor {
        return Err("inactive, record-armed or input-monitored sources cannot be bounced offline".into());
    }
    if !(8_000..=768_000).contains(&s.sample_rate.hz()) {
        return Err("unsupported session sample rate".into());
    }
    validate_metadata(s, t)?;
    let strip_ch = strip_channels(t, 2);
    if t.channels() > MAX_CHANNELS || range.start < 0 || range.end <= range.start || capture_end <= range.start || capture_end > range.end {
        return Err("unsupported track width or empty/negative range".into());
    }
    if !options.pan && t.kind == TrackKind::Instrument && t.channels() == 1 {
        return Err("mono Instrument Pan-off requires an explicit stereo-to-mono policy; use Pan-on or a stereo Instrument".into());
    }
    if t.kind == TrackKind::Instrument {
        checked_midi_offset(s, t)?;
    }
    let format = if options.pan {
        match t.mixer.output {
            Route::Main => {
                if s.outputs.first().is_some_and(|o| o.format.channels() > MAX_CHANNELS) {
                    return Err("main output exceeds the 16-channel renderer".into());
                }
                s.main_format()
            }
            Route::Bus(b) => s.bus(b).map(|b| b.format).ok_or_else(|| "output bus is missing".to_string())?,
            _ => return Err("Pan-on requires a single Main or internal Bus output; hardware/None outputs are unsupported".into()),
        }
    } else {
        t.format
    };
    if format.channels() > MAX_CHANNELS {
        return Err("output width exceeds the 16-channel renderer".into());
    }
    let frames = usize::try_from(range.end.checked_sub(range.start).ok_or_else(|| "range overflow".to_string())?)
        .map_err(|_| "range exceeds platform size".to_string())?;
    let width = strip_ch.max(format.channels()).max(2);
    // A fresh instrument must play earlier notes to establish voices at selection start.
    // A negative playback offset can put those note-ons before session zero.
    // Preroll is discarded block-by-block; bound its CPU span as well as delivered PCM.
    let processing_frames = if t.kind == TrackKind::Instrument {
        let start = checked_midi_offset(s, t)?.min(0);
        usize::try_from(range.end.checked_sub(start).ok_or_else(|| "instrument preroll overflow".to_string())?)
            .map_err(|_| "instrument preroll exceeds platform size".to_string())?
    } else {
        frames
    };
    if processing_frames > MAX_RENDER_SAMPLES / width {
        return Err("range exceeds the offline render limit".into());
    }
    let mut plugins = 0usize;
    for ins in t.mixer.inserts.iter().flatten().filter(|i| i.active && !i.bypass) {
        builtin(ins, false)?;
        if ins.plugin == "ir_reverb"
            && let Some(id) = ins.sample
        {
            audio(s, id, false)?;
            if s.pool.get(id).and_then(|sample| streamed(sample)).is_some() {
                return Err("IR Reverb requires a fully loaded impulse response".into());
            }
        }
        plugins += 1;
    }
    if t.automation.iter().any(|l| matches!(&l.param, AutoParam::Plugin { param, .. } if param == "lookahead") && !l.points.is_empty()) {
        return Err("automated insert lookahead is unsupported".into());
    }
    if t.kind == TrackKind::Instrument {
        let ins = t.instrument.as_ref().filter(|i| i.active && !i.bypass).ok_or_else(|| "an active built-in instrument is required".to_string())?;
        builtin(ins, true)?;
        if ins.plugin == "sampler" {
            let id = ins.sample.ok_or_else(|| "Sampler has no loaded sample".to_string())?;
            audio(s, id, false)?;
            if s.pool.get(id).and_then(|sample| streamed(sample)).is_some() {
                return Err("Sampler bounce requires its sample fully loaded into memory".into());
            }
        }
        plugins += 1;
    }
    // MaxDelay currently reserves 2.01 seconds/channel; the other registered processors use
    // less. Four seconds/channel + fixed overhead covers preparation (including the initial
    // 48 kHz preparation), parameter state and channel-strip sub-processors conservatively.
    // This is a policy estimate of current built-ins, not a formal bound on allocator overhead.
    let per_plugin = add(mul(mul(s.sample_rate.hz().max(48_000) as usize, strip_ch)?, 16)?, 1 << 20)?;
    let mut workspace = mul(plugins, per_plugin)?;
    for c in t.clips() {
        if c.length <= 0 || c.start < 0 || c.start.checked_add(c.length).is_none() || !c.stretch.is_finite() || c.stretch <= 0.0 {
            return Err("invalid clip range/stretch".into());
        }
        match (&c.content, t.kind) {
            (ClipContent::Audio { source, offset }, TrackKind::Audio) if !c.muted => {
                audio(s, *source, true)?;
                let frames = s.pool.get(*source).map_or(0, |a| source_frames(a));
                let last = *offset as f64 + (c.length - 1) as f64 / c.stretch;
                if *offset < 0 || !last.is_finite() || last.floor() >= frames as f64 {
                    return Err("audio clip exceeds loaded source coverage".into());
                }
            }
            (ClipContent::Audio { .. }, TrackKind::Audio) => {}
            (ClipContent::Midi { sequence }, TrackKind::Instrument) => {
                if c.stretch != 1.0 {
                    return Err("MIDI clip stretch is unsupported by this Instrument bounce subset".into());
                }
                if sequence.notes.iter().any(|n| {
                    n.pitch > 127
                        || n.velocity == 0
                        || n.velocity > 127
                        || n.channel > 15
                        || n.release_velocity > 127
                        || n.start < 0
                        || n.length <= 0
                        || n.start.checked_add(n.length).is_none()
                }) {
                    return Err("invalid MIDI note range/value".into());
                }
            }
            _ => return Err("track contains unsupported clip content".into()),
        }
        if s.edit.flag(&format!("clip_fx.bypass.{}", c.id.0)) {
            continue;
        }
        let prefix = format!("clip_fx.{}.", c.id.0);
        let mut fx_count = 0usize;
        let mut fx_bytes = 0usize;
        for (key, value) in s.edit.values.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)) {
            fx_count += 1;
            fx_bytes = add(fx_bytes, key.len())?;
            if fx_count > 64 || fx_bytes > 8192 {
                return Err("Clip Effects metadata exceeds the bounded export limit".into());
            }
            if !value.is_finite() || (key.ends_with("comp.lookahead") && *value != 0.0) {
                return Err("nonfinite Clip Effects or clip compressor lookahead is unsupported".into());
            }
        }
        if fx_count > 0 {
            workspace = add(workspace, add(mul(strip_ch, add(s.sample_rate.hz() as usize / 25, 1 << 17)?)?, fx_bytes)?)?;
        }
    }
    if t.kind == TrackKind::Instrument {
        check_note_queue(s, t, capture_end)?;
    }
    // PCM + worst-case integer/float codec output; extra block buffers, strip state, and
    // lazy per-clip effect buffers. No latency extension is allocated in this first subset.
    let memory_bytes = add(add(mul(mul(processing_frames, format.channels())?, 12)?, workspace)?, mul(width, BLOCK * 32)?)?;
    if workspace > MAX_BOUNCE_BYTES {
        return Err("Plugin workspaces exceed the 512 MiB Track Bounce allocation budget".into());
    }
    Ok(Plan { track: id, range, capture_end, format, frames, processing_frames, memory_bytes, options })
}

fn planar(ch: usize, frames: usize) -> std::result::Result<Vec<Vec<f32>>, String> {
    let mut out = Vec::new();
    out.try_reserve_exact(ch).map_err(|_| "cannot allocate channel list".to_string())?;
    for _ in 0..ch {
        let mut c = Vec::new();
        c.try_reserve_exact(frames).map_err(|_| "cannot allocate rendered channel".to_string())?;
        c.resize(frames, 0.0);
        out.push(c);
    }
    Ok(out)
}

/// Render only the selected strip. Other tracks and their plugin slots are never instantiated,
/// even if they are inactive. Session/VCA metadata is read immutably, not cloned into a mixer.
pub fn render(s: &Session, p: &Plan) -> std::result::Result<Vec<Vec<f32>>, String> {
    render_with_cancel(s, p, || false)
}

/// Renders as [render], checking cooperative cancellation before each strip block.
pub fn render_with_cancel(s: &Session, p: &Plan, canceled: impl Fn() -> bool) -> std::result::Result<Vec<Vec<f32>>, String> {
    if canceled() {
        return Err("Track Bounce canceled".into());
    }
    // Plans are public values: revalidate before any plugin/workspace/PCM allocation.
    let checked = plan(s, p.track, p.range, p.capture_end, p.options)?;
    if checked.format != p.format || checked.frames != p.frames || checked.processing_frames != p.processing_frames {
        return Err("Track Bounce plan changed".into());
    }
    let t = s.track(p.track).ok_or_else(|| "source disappeared".to_string())?;
    let ch = strip_channels(t, 2);
    let mut strip = Strip::new();
    strip.bounce_skip_fader = !p.options.volume;
    strip.buf = planar(ch, BLOCK)?;
    strip.scratch = vec![0.0; BLOCK];
    strip.steps = super::param_steps::room(ch);
    let mut adopt = HashMap::new();
    let mut retired = Vec::new();
    let mut slots = SlotCtx {
        sr: s.sample_rate.as_f64() as f32,
        mb: BLOCK,
        external: false,
        offline: true,
        session: s,
        unload: &[],
        offered: &mut super::parts::Offered::default(),
        adopt: &mut adopt,
        retired: &mut retired,
    };
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        strip.plugins.push(match ins.as_ref().filter(|i| i.active && !i.bypass) {
            Some(ins) => {
                let mut slot = slots.make(t.id, i, ins, ch).ok_or_else(|| "built-in effect unavailable".to_string())?;
                // Start this fresh offline instance at its saved settings. A
                // smooth transition from factory defaults would leak dry signal.
                for (key, value) in &ins.params {
                    slot.plugin.set_param(key, *value);
                }
                sync_impulse(&mut slot, ins, s, false);
                slot.plugin.reset();
                Some(slot)
            }
            None => None,
        });
    }
    if let Some(ins) = t.instrument.as_ref().filter(|_| t.kind == TrackKind::Instrument) {
        strip.instrument = Some(slots.make(t.id, INSTRUMENT_SLOT, ins, ch).ok_or_else(|| "built-in instrument unavailable".to_string())?);
        sync_sample(t.id, &mut strip, Some(ins), s, slots.offered);
    }
    let mut out = planar(p.format.channels(), p.frames)?;
    let empty_busses = HashMap::new();
    // A source-only bounce has no monitored bus delay. Use each block's own clock.
    let live = |bus_pos| LiveInput {
        bus_pos,
        input: &[],
        midi: &[],
        ports: None,
        midi_lost: 0,
        audition: &[],
        audition_lost: false,
        direct_monitor_available: false,
        armed_input: super::ArmedInput::Clips,
        monitor_only: false,
        recording: false,
    };
    let mut routed = planar(p.format.channels(), BLOCK)?;
    let processing_start = if t.kind == TrackKind::Instrument { checked_midi_offset(s, t)?.min(0) } else { p.range.start };
    let read_errors = READ_FAILURES.get();
    let mut done = 0usize;
    while done < p.processing_frames {
        if canceled() {
            return Err("Track Bounce canceled".into());
        }
        let mut n = p.processing_frames.saturating_sub(done).min(BLOCK);
        let pos = processing_start.checked_add(done as i64).ok_or_else(|| "render position overflow".to_string())?;
        if pos < p.capture_end {
            let until_capture =
                p.capture_end.checked_sub(pos).and_then(|d| usize::try_from(d).ok()).ok_or_else(|| "capture boundary overflow".to_string())?;
            n = n.min(until_capture);
        }
        if pos == p.capture_end {
            // The strip releases held notes by channel and clears sustain on the first tail block.
            strip.bounce_skip_source = true;
        }

        let block = Block { pos, frames: n, start: Some(processing_start), soloed_out: false, pre_tap: false, solo_ramp: None };
        process_strip(s, t, &mut strip, &empty_busses, &live(pos), block);
        // Realtime mixing silences a failed plugin's block. File delivery must still fail,
        // rather than publish that contained silence as a successful source render.
        if strip.failures.count != 0 {
            return Err("renderer returned nonfinite plugin audio; no file delivered".into());
        }
        if strip.latency != 0 {
            return Err("insert latency is unsupported by source-only Track Bounce".into());
        }
        if strip.muted {
            for channel in &mut strip.buf {
                channel.fill(0.0);
            }
        }
        if p.options.pan {
            for c in &mut routed {
                c.fill(0.0);
            }
            let mut start = 0;
            while start < n {
                let (at, end) = pan_segment(t, strip.clock, start, n);
                let pan = PanSpec { stereo: pan_pair(t, ch, at), surround: t.mixer.surround.as_ref() };
                let matrix = build_matrix(strip_format(t, ch), ch, p.format, routed.len(), &pan, PanLaw::Minus3);
                apply_matrix_span(&strip.buf, start..end, &mut routed, &matrix, 1.0);
                start = end;
            }
        }
        let source = if p.options.pan { &routed } else { &strip.buf };
        let block_end = pos.checked_add(n as i64).ok_or_else(|| "render position overflow".to_string())?;
        let keep_start = pos.max(p.range.start);
        if block_end > keep_start {
            let dst_start = usize::try_from(keep_start - p.range.start).map_err(|_| "invalid output offset".to_string())?;
            let src_start = usize::try_from(keep_start - pos).map_err(|_| "invalid strip offset".to_string())?;
            let count = n.saturating_sub(src_start);
            for (dst, src) in out.iter_mut().zip(source.iter()) {
                let d = dst.get_mut(dst_start..dst_start + count).ok_or_else(|| "incomplete output channel".to_string())?;
                let a = src.get(src_start..src_start + count).ok_or_else(|| "incomplete strip channel".to_string())?;
                for (d, a) in d.iter_mut().zip(a) {
                    if !a.is_finite() {
                        return Err("renderer returned nonfinite audio; no file delivered".into());
                    }
                    *d = *a;
                }
            }
        }
        done += n;
    }
    if READ_FAILURES.get() != read_errors {
        return Err("could not read a source file while rendering Track Bounce".into());
    }
    Ok(out)
}

// Count the note edges in each block of the actual preroll and capture.
// Reserve room for releasing held notes. The tail starts its own block.
fn check_note_queue(s: &Session, t: &Track, capture_end: Samples) -> Result<(), String> {
    let offset = checked_midi_offset(s, t)?;
    let start = offset.min(0);
    let delay = super::midi::rtp_delay(s, t.id);
    let duration = s.edit.value(&format!("rtp.{}.duration", t.id.0), 100.0).clamp(1.0, 1000.0) / 100.0;
    let mut edges = HashMap::<i64, usize>::new();
    for clip in t.clips().iter().filter(|c| !c.muted) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        for note in &sequence.notes {
            let tick = base.saturating_add(super::midi::delayed_tick(note.start, delay));
            let on = s.tempo.tick_to_samples(tick, s.sample_rate).max(clip.start);
            if on >= clip.end() {
                continue;
            }
            let end_tick = tick.saturating_add(((note.length as f64 * duration) as i64).max(1));
            let off = s.tempo.tick_to_samples(end_tick, s.sample_rate).min(clip.end()).max(on);
            if off.saturating_add(offset) < start {
                continue;
            }
            for at in [on, off] {
                let at = at.saturating_add(offset).max(start);
                if at >= capture_end {
                    continue;
                }
                let count = edges.entry(at.saturating_sub(start) / BLOCK as i64).or_default();
                *count += 1;
                if *count > 256 {
                    return Err("Instrument Track Bounce supports at most 256 note events per 1024-frame block".into());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{Options, plan, render, source_end};
    use craft_audio::AudioBuffer;
    use soundcraft_dsp::db_to_gain;
    use soundcraft_model::{AutoParam, ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackId, TrackKind};
    use soundcraft_time::Range;
    use std::sync::Arc;

    fn mono(session: &mut Session, value: f32) -> TrackId {
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let clip = session.new_clip_id();
        let id = SourceId(clip.0);
        let sample_rate = session.sample_rate.hz();
        session.pool.insert(id, Arc::new(SourceAudio::new(AudioBuffer { sample_rate, channels: vec![vec![value; 256]] })));
        session.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "mono", id, 0, 0, 256));
        track
    }

    #[test]
    fn independent_source_keeps_width_and_ignores_another_solo_and_hosted_slot() {
        let mut s = Session::default();
        let id = mono(&mut s, 0.25);
        let other = mono(&mut s, 0.75);
        let tr = s.track_mut(other).unwrap();
        tr.mixer.solo = true;
        tr.mixer.inserts[0] = Some(Insert::new("vst3:unavailable"));
        let p = plan(&s, id, Range::new(8, 32), 32, Options { volume: false, pan: false }).unwrap();
        assert_eq!(source_end(&s, s.track(id).unwrap()).unwrap(), 256);
        assert_eq!(render(&s, &p).unwrap(), [vec![0.25; 24]]);
    }

    #[test]
    fn pan_automation_follows_segment_boundaries_and_tail_cuts_source() {
        let mut s = Session::default();
        let id = mono(&mut s, 0.25);
        let tr = s.track_mut(id).unwrap();
        let lane = tr.lane_mut(&AutoParam::Pan(0));
        lane.set_point(0, -1.0);
        lane.set_point(128, 1.0);
        let p = plan(&s, id, Range::new(0, 256), 192, Options { volume: true, pan: true }).unwrap();
        let out = render(&s, &p).unwrap();
        assert_eq!(out.len(), 2);
        assert!(out[0][0] > 0.24 && out[1][0].abs() < 1e-6);
        assert!(out[1][160] > 0.24 && out[0][160].abs() < 1e-6);
        // Check every segment of the ramp against the playback mixer, including the
        // transition between blocks. Only Bounce cuts the source at the tail.
        let playback = crate::render_range(&s, Range::new(0, 192), 64);
        assert_eq!(playback.len(), out.len());
        for (channel, reference) in out.iter().zip(playback) {
            assert_eq!(&channel[..192], reference);
        }
        assert!(out.iter().all(|c| c[192..].iter().all(|sample| *sample == 0.0)));
    }

    #[test]
    fn disabling_fader_gain_does_not_disable_the_vca_mute() {
        let mut s = Session::default();
        let id = mono(&mut s, 0.25);
        let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, None);
        s.track_mut(vca).unwrap().mixer.mute = true;
        let track = s.track_mut(id).unwrap();
        track.mixer.vca = Some(vca.0);
        track.mixer.trim_db = -6.0;
        let options = Options { volume: false, pan: false };
        let p = plan(&s, id, Range::new(0, 2), 2, options).unwrap();
        assert_eq!(render(&s, &p).unwrap(), [vec![0.0; 2]]);
        s.track_mut(vca).unwrap().mixer.mute = false;
        let p = plan(&s, id, Range::new(0, 2), 2, options).unwrap();
        assert_eq!(render(&s, &p).unwrap(), [vec![0.25 * db_to_gain(-6.0); 2]]);
    }

    #[test]
    fn refutes_malformed_plan_and_saturates_preroll() {
        let mut s = Session::default();
        let id = mono(&mut s, 0.25);
        let mut p = plan(&s, id, Range::new(0, 2), 2, Options { volume: false, pan: false }).unwrap();
        p.processing_frames = 1;
        assert_eq!(p.preroll_frames(), 0);
        assert!(render(&s, &p).is_err());
        assert!(plan(&s, id, Range::new(0, i64::MAX), i64::MAX, Options { volume: false, pan: false }).is_err());
    }

    #[test]
    fn bypassed_clip_lookahead_does_not_block_an_unprocessed_bounce() {
        let mut s = Session::default();
        let t = mono(&mut s, 0.25);
        let id = s.track(t).unwrap().clips()[0].id.0;
        s.edit.values.insert(format!("clip_fx.{id}.comp.lookahead"), 5.0);
        let preview = |s: &Session| plan(s, t, Range::new(0, 256), 256, Options { volume: true, pan: false });
        assert!(preview(&s).is_err());
        s.edit.set_flag(&format!("clip_fx.bypass.{id}"), true);
        assert_eq!(render(&s, &preview(&s).unwrap()).unwrap()[0], vec![0.25; 256]);
    }

    #[test]
    fn a_wet_insert_uses_its_response_and_refuses_a_missing_response() {
        let mut s = Session::default();
        let t = mono(&mut s, 0.25);
        let mut ins = Insert::new("ir_reverb");
        ins.params.insert("mix".into(), 100.0);
        ins.sample = Some(SourceId(910));
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let preview = |s: &Session| plan(s, t, Range::new(0, 256), 256, Options { volume: true, pan: false });
        assert!(preview(&s).is_err());
        let mut ir = vec![0.0; 65];
        ir[64] = 1.0;
        s.pool.insert(SourceId(910), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![ir] })));
        let out = render(&s, &preview(&s).unwrap()).unwrap();
        assert!(out[0][..64].iter().all(|x| x.abs() < 1e-5));
        assert!(out[0][64..].iter().any(|x| x.abs() > 0.1));
    }

    #[test]
    fn the_tail_releases_a_note_that_outlasts_the_capture() {
        use soundcraft_midi::{Note, Sequence};
        let mut s = Session::default();
        let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let note = Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 12_000 };
        let clip = Clip::midi(s.new_clip_id(), "held", 0, 240_000, Sequence { notes: vec![note], ..Default::default() });
        let t = s.track_mut(id).unwrap();
        t.instrument = Some(Insert::new("subtractive_synth"));
        t.playlist_mut().unwrap().clips.push(clip);
        let bounce = |end| {
            let p = plan(&s, id, Range::new(0, 96_000), end, Options { volume: true, pan: false }).unwrap();
            render(&s, &p).unwrap()
        };
        let tail = bounce(8_003);
        let sustained = bounce(96_000);
        assert!(tail[0][..8_003].iter().any(|x| x.abs() > 0.001));
        assert!(sustained[0][90_000..].iter().any(|x| x.abs() > 0.001));
        assert!(tail[0][90_000..].iter().all(|x| x.abs() < 0.0001));
    }

    #[test]
    fn long_instrument_parts_fit_but_an_overfull_event_block_is_refused() {
        use soundcraft_midi::{Note, Sequence};
        let part = |spacing: i64| {
            let mut s = Session::default();
            let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
            let mut seq = Sequence::default();
            for i in 0i64..300 {
                seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: i * spacing, length: 12 });
            }
            let clip = Clip::midi(s.new_clip_id(), "notes", 0, 960_000, seq);
            let t = s.track_mut(id).unwrap();
            t.instrument = Some(Insert::new("subtractive_synth"));
            t.playlist_mut().unwrap().clips.push(clip);
            (s, id)
        };
        let preview = |s: &Session, id| plan(s, id, Range::new(0, 960_000), 960_000, Options { volume: true, pan: false });
        let (s, id) = part(96);
        let plan = preview(&s, id).unwrap();
        let out = render(&s, &plan).unwrap();
        assert!(out[0][400_000..].iter().any(|x| x.abs() > 0.001));
        let (s, id) = part(0);
        assert!(preview(&s, id).unwrap_err().contains("note events"));
    }
}
