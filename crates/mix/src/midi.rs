use super::clips::Key;
use super::live_midi::{ChannelRoute, LiveNotes, SentControls, Voice};
use super::strip::{HELD_NOTES, PluginSlot, Strip};
use super::{Clip, ClipContent, CtrlKind, Range, SampleSource, Samples, Session, SourceAudio, Track};
use std::sync::Arc;

/// The track's MIDI Track Offset (`midi.offset.<id>` in the edit values), in samples. Looked up
/// without formatting the key, since this runs on the audio thread every block.
pub fn midi_offset(s: &Session, t: &Track) -> i64 {
    const PREFIX: &str = "midi.offset.";
    s.edit
        .values
        .range::<str, _>((std::ops::Bound::Included(PREFIX), std::ops::Bound::Unbounded))
        .take_while(|(k, _)| k.starts_with(PREFIX))
        .find(|(k, _)| k.get(PREFIX.len()..).and_then(|id| id.parse::<u64>().ok()) == Some(t.id.0))
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
        .map_or(0, |v| v as i64)
}

/// The track's MIDI Real-Time Properties delay (`rtp.<id>.delay` in the edit values), in ticks.
pub fn rtp_delay(s: &Session, track: super::TrackId) -> i64 {
    if s.edit.values.is_empty() {
        return 0;
    }
    Key::new(format_args!("rtp.{}.delay", track.0)).map_or(0.0, |k| s.edit.value(k.as_str(), 0.0)).clamp(-1e7, 1e7) as i64
}

/// The pitches of `track` that its drum grid keeps silent, a bit each: those muted and, with any soloed, those that aren't.
/// Reads words of 32 pitches from the edit values and allocates nothing.
pub fn silenced_pitches(s: &Session, track: super::TrackId) -> u128 {
    if s.edit.values.is_empty() {
        return 0;
    }
    let words = |what: &str| {
        (0u32..4).fold(0u128, |m, w| {
            let word = Key::new(format_args!("drum.{}.{what}.{w}", track.0)).map_or(0.0, |k| s.edit.value(k.as_str(), 0.0));
            m | u128::from(word.clamp(0.0, f64::from(u32::MAX)) as u32) << (w * 32)
        })
    };
    let (mute, solo) = (words("mute"), words("solo"));
    if solo == 0 { mute } else { mute | !solo }
}

/// Where an event at `tick` of a MIDI clip plays after the track's `delay` ([`rtp_delay`]), in
/// ticks from the clip's start: never before the clip's own start.
pub fn delayed_tick(tick: i64, delay: i64) -> i64 {
    tick.saturating_add(delay).max(0)
}

/// The sample where `clip` plays an event at `tick` (from the session start): never before the clip's
/// own start. A clip that starts between two ticks counts its ticks from the nearest one. When that is
/// the one before, a block that starts in between would miss what the clip begins with.
fn event_sample(s: &Session, clip: &Clip, tick: i64) -> Samples {
    s.tempo.tick_to_samples(tick, s.sample_rate).max(clip.start)
}

/// Send note on/offs and controllers for MIDI clips overlapping the block. With `chase` (the
/// first block after a start or seek), notes already sounding at `pos` are struck at the block
/// start too, so a chord that began before a seek is heard rather than skipped until the next one.
///
/// `live` holds the notes played live on the same instrument. Instruments end notes by pitch, so
/// a clip note-off is not sent while a live key holds that pitch: the key's own release ends it.
/// A note-off held back that way is told to `live`: when the key goes up earlier in the same
/// block, the note still lasts until the clip's note-off.
// The block, the instrument, its held and live notes, and whether this block chases: one call per
// block from `render_instrument`, so a struct would only repack these.
#[allow(clippy::too_many_arguments)]
pub(crate) fn schedule_notes(
    s: &Session,
    t: &Track,
    pos: Samples,
    frames: usize,
    inst: &mut PluginSlot,
    held: &mut Vec<Voice>,
    live: &mut LiveNotes,
    chase: bool,
) {
    let sr = s.sample_rate;
    let route = live.route();
    // MIDI Track Offsets: the track's notes sound `offset` samples later (earlier if negative), so
    // the block looks that far back into the clips.
    let offset = midi_offset(s, t);
    let pos = pos.saturating_sub(offset);
    let end = pos.saturating_add(frames as i64);
    let silent = silenced_pitches(s, t.id);
    // Passes over all the clips on one sample, so overlapping clips keep the order too:
    // note-offs, then controllers and Program Change, then note-ons. An instrument reads a
    // controller when a note starts, so it must come first; before a note-off it would be applied
    // to the note it is about to release (a pedal down would sustain it). A last pass sends the
    // pedal down that falls on the end tick of a note struck and released on one sample.
    for pass in 0..4 {
        for clip in t.clips() {
            if clip.muted {
                continue;
            }
            let ClipContent::Midi { sequence } = &clip.content else { continue };
            // A note-off clamped to the clip end falls on the first sample after the
            // clip, so a block starting exactly there still releases its notes.
            if !clip.range().overlaps(&Range { start: pos, end }) && clip.end() != pos {
                continue;
            }
            let base = s.tempo.samples_to_ticks(clip.start, sr);
            // MIDI Real-Time Properties (non-destructive velocity/transpose/duration/delay).
            let rtp = |name: &str, d: f64| Key::new(format_args!("rtp.{}.{name}", t.id.0)).map_or(d, |k| s.edit.value(k.as_str(), d));
            let (dv, dp, dur) = if s.edit.values.is_empty() {
                (0i64, 0i64, 1.0f64)
            } else {
                (
                    rtp("velocity", 0.0).clamp(-127.0, 127.0) as i64,
                    rtp("transpose", 0.0).clamp(-127.0, 127.0) as i64,
                    rtp("duration", 100.0).clamp(1.0, 1000.0) / 100.0,
                )
            };
            let delay = rtp_delay(s, t.id);
            // The block in clip ticks, one tick wider on each side so rounding never drops an event.
            let near = s.tempo.samples_to_ticks(pos, sr).saturating_sub(base).saturating_sub(1)
                ..=s.tempo.samples_to_ticks(end, sr).saturating_sub(base).saturating_add(1);
            if pass == 1 || pass == 3 {
                // Whether the clips of the track have a note struck and released on one sample
                // (see `instant` below) that ends at the tick `abs` (ticks from the session start).
                let ends_instant_note = |abs: i64| {
                    t.clips().iter().filter(|c| !c.muted).any(|c| {
                        let ClipContent::Midi { sequence } = &c.content else { return false };
                        let cbase = s.tempo.samples_to_ticks(c.start, sr);
                        sequence.notes.iter().any(|n| {
                            let start = cbase.saturating_add(delayed_tick(n.start, delay));
                            let stop = start.saturating_add(((n.length as f64 * dur) as i64).max(1));
                            start < abs
                                && abs <= stop
                                && event_sample(s, c, start) < c.end()
                                && s.tempo.tick_to_samples(stop, sr).min(c.end()) <= event_sample(s, c, start)
                        })
                    })
                };
                // Events before tick 0 are what a start trim hid: they don't play.
                for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
                    let tick = delayed_tick(c.tick, delay);
                    if !near.contains(&tick) {
                        continue;
                    }
                    // A pedal down on the tick where such a note ends comes after the note's
                    // note-off (pass 3), not before its note-on: the pedal must not sustain it.
                    let pedal_down = matches!(c.kind, CtrlKind::Cc(64)) && c.value >= 64;
                    if (pass == 3) != (pedal_down && ends_instant_note(base.saturating_add(tick))) {
                        continue;
                    }
                    let at = event_sample(s, clip, base.saturating_add(tick));
                    if at >= pos && at < end && at < clip.end() {
                        inst.plugin.midi(usize::try_from(at - pos).unwrap_or(0), ctrl_message(route.map(c.channel), c.kind, c.value, dp));
                    }
                }
                continue;
            }
            for n0 in &sequence.notes {
                // Only the note-on is left out: a drum muted while it sounds still ends.
                if pass == 2 && (silent >> n0.pitch.min(127) & 1 == 1 || soundcraft_midi::is_muted(n0)) {
                    continue;
                }
                let mut n = *n0;
                n.velocity = (i64::from(n.velocity) + dv).clamp(1, 127) as u8;
                n.pitch = (i64::from(n.pitch) + dp).clamp(0, 127) as u8;
                n.length = ((n.length as f64 * dur) as i64).max(1);
                n.start = delayed_tick(n.start, delay);
                // A note whose on and off both fall outside the block sends nothing: skip it before
                // converting its positions, so a long sequence costs a comparison per note per block.
                if n.start > *near.end() || n.start.saturating_add(n.length) < *near.start() {
                    continue;
                }
                let on = event_sample(s, clip, base.saturating_add(n.start));
                let off = s.tempo.tick_to_samples(base.saturating_add(n.start).saturating_add(n.length), sr).min(clip.end());
                if on >= clip.end() {
                    continue;
                }
                // A note whose ends round to one sample (a high tempo at a low sample rate) is
                // struck and released together in the note-on pass: its note-off cannot come
                // first, or the note would stay held.
                let instant = off <= on;
                let voice = route.voice(n.channel, n.pitch);
                let off_here = off >= pos && off < end;
                if pass == 2 && ((on >= pos && on < end) || (chase && on < pos && off > pos)) {
                    let at = usize::try_from(on - pos).unwrap_or(0);
                    voice.on(inst.plugin.as_mut(), at, n.velocity);
                    if instant {
                        if live.holds(voice) {
                            live.clip_off_held_back(voice, at);
                        } else {
                            voice.off(inst.plugin.as_mut(), at);
                        }
                    } else if !off_here && !held.contains(&voice) && held.len() < HELD_NOTES {
                        // A note that also ends in this block is not held past it.
                        held.push(voice);
                    }
                }
                if pass == 0 && off_here && !instant {
                    let at = usize::try_from(off - pos).unwrap_or(0);
                    if live.holds(voice) {
                        live.clip_off_held_back(voice, at);
                    } else {
                        voice.off(inst.plugin.as_mut(), at);
                    }
                    held.retain(|p| *p != voice);
                }
            }
        }
    }
}

/// A controller event as a MIDI 1.0 message on `channel` (0 to 15), with `transpose`
/// applied to a poly-pressure key.
fn ctrl_message(channel: u8, kind: CtrlKind, value: i32, transpose: i64) -> [u8; 3] {
    let v7 = value.clamp(0, 127) as u8;
    match kind {
        CtrlKind::Cc(n) => [0xB0 | channel, n & 0x7F, v7],
        CtrlKind::PitchBend => {
            let v = value.saturating_add(8192).clamp(0, 16383);
            [0xE0 | channel, (v & 0x7F) as u8, (v >> 7) as u8]
        }
        CtrlKind::ChannelPressure => [0xD0 | channel, v7, 0],
        CtrlKind::PolyPressure(k) => [0xA0 | channel, (i64::from(k) + transpose).clamp(0, 127) as u8, v7],
        CtrlKind::Program => [0xC0 | channel, v7, 0],
    }
}

/// Before an instrument plays from `pos`: reset its controllers, then send each one the last value
/// it had on this track before `pos`, on each of the channels of `route`. Returns the control changes that were given a
/// value.
pub(crate) fn chase_controllers(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot, route: ChannelRoute) -> SentControls {
    let mut sent = SentControls::default();
    for (channel, sent) in (0u8..16).zip(&mut sent).filter(|(c, _)| route.channels().contains(c)) {
        *sent = chase_channel(s, t, pos, inst, route, channel);
    }
    sent
}

/// [`chase_controllers`] on one channel of the instrument.
fn chase_channel(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot, route: ChannelRoute, channel: u8) -> u128 {
    inst.plugin.midi(0, [0xB0 | channel, 121, 0]);
    let pos = pos.saturating_sub(midi_offset(s, t));
    const BEND: usize = 128;
    const PRESSURE: usize = 129;
    const PROGRAM: usize = 130;
    // MIDI Real-Time Properties: the delay moves the track's controllers as it does when they
    // are played (`schedule_notes`), so a value is in the past here when it was already sent.
    let delay = rtp_delay(s, t.id);
    let mut last = [(i64::MIN, 0i32); 131];
    let mut sent = 0u128;
    let sr = s.sample_rate;
    for clip in t.clips() {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        if clip.muted || clip.start >= pos {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let until = pos.min(clip.end());
        for c in sequence.ctrls.iter().filter(|c| c.tick >= 0 && route.map(c.channel) == channel) {
            let slot = match c.kind {
                CtrlKind::Cc(n) => usize::from(n & 0x7F),
                CtrlKind::PitchBend => BEND,
                CtrlKind::ChannelPressure => PRESSURE,
                CtrlKind::Program => PROGRAM,
                CtrlKind::PolyPressure(_) => continue,
            };
            let at = event_sample(s, clip, base.saturating_add(delayed_tick(c.tick, delay)));
            if at < until
                && let Some(l) = last.get_mut(slot)
                && at >= l.0
            {
                *l = (at, c.value);
            }
        }
    }
    for (slot, &(at, value)) in last.iter().enumerate() {
        let kind = match slot {
            BEND => CtrlKind::PitchBend,
            PRESSURE => CtrlKind::ChannelPressure,
            PROGRAM => CtrlKind::Program,
            n => CtrlKind::Cc(u8::try_from(n).unwrap_or(0)),
        };
        if at != i64::MIN {
            inst.plugin.midi(0, ctrl_message(channel, kind, value, 0));
            if slot < 128 {
                sent |= 1u128 << slot;
            }
        }
    }
    sent
}

/// Session audio shared with a sample-playing instrument.
pub(crate) struct PoolSample(pub(crate) Arc<SourceAudio>);

impl SampleSource for PoolSample {
    fn sample_rate(&self) -> f32 {
        self.0.buffer.sample_rate as f32
    }
    fn num_channels(&self) -> usize {
        self.0.buffer.channels.len()
    }
    fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.0.channel(ch)
    }
}

/// Hands an insert that plays an impulse response (the IR Reverb) the audio of its
/// insert's source when it changed: a new response, a cleared one, or a new instance. The plugin
/// works the response out here, so this belongs to [`MixEngine::sync`](crate::MixEngine::sync),
/// which may allocate, and never to a render. Missing media plays no reverb.
pub(crate) fn sync_impulse(slot: &mut PluginSlot, want: &soundcraft_model::Insert, s: &Session, external: bool) {
    let audio = want.sample.and_then(|id| s.pool.get(id));
    let same = match (slot.impulse.as_ref(), audio) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if same {
        return;
    }
    // A realtime host makes the instance for each response, and for none, off the audio thread
    // (`create_spec_instance`), and `sync` adopts it: nothing is worked out or freed here. Until
    // that instance arrives the slot plays what it has.
    if external {
        slot.impulse = audio.cloned();
        return;
    }
    let taken = slot.plugin.load_impulse(audio.map(|a| PoolSample(Arc::clone(a))).as_ref().map(|p| p as &dyn SampleSource));
    // A plugin that plays no impulse response is not asked again for the same audio.
    let _ = taken;
    slot.impulse = audio.cloned();
}

/// Hands a strip's instrument the audio of its insert's sample source when it changed (a new
/// sample, a cleared one, or a new instance). Missing media plays nothing.
pub(crate) fn sync_sample(strip: &mut Strip, want: Option<&soundcraft_model::Insert>, s: &Session) {
    let audio = want.and_then(|i| i.sample).and_then(|id| s.pool.get(id));
    let same = match (strip.sample.as_ref(), audio) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if same {
        return;
    }
    if let Some(inst) = strip.instrument.as_mut() {
        let shared = audio.map(|a| Arc::new(PoolSample(Arc::clone(a))) as Arc<dyn SampleSource>);
        inst.plugin.set_sample(shared);
    }
    strip.sample = audio.cloned();
}
