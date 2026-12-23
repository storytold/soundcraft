use super::clips::Key;
use super::live_midi::LiveNotes;
use super::strip::{PluginSlot, Strip};
use super::{ClipContent, CtrlKind, Range, SampleSource, Samples, Session, SourceAudio, Track};
use soundcraft_midi::Note;
use soundcraft_model::ClipId;
use std::sync::Arc;

/// The track's MIDI Track Offset (`midi.offset.<id>` in the edit values), in samples. Looked up
/// without formatting the key, since this runs on the audio thread every block.
fn midi_offset(s: &Session, t: &Track) -> i64 {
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

/// Where an event at `tick` of a MIDI clip plays after the track's `delay` ([`rtp_delay`]), in
/// ticks from the clip's start: never before the clip's own start.
pub fn delayed_tick(tick: i64, delay: i64) -> i64 {
    tick.saturating_add(delay).max(0)
}

/// The most notes a track's clips can hold at once: one per pitch.
const PITCHES: usize = 128;

/// When a note the clips hold ends.
#[derive(Clone, Copy)]
struct NoteEnd {
    clip: ClipId,
    /// In ticks from the session start.
    tick: i64,
    /// The note is longer than its clip, so it goes on over whatever follows the clip.
    past_clip: bool,
}

/// The notes a track's clips hold on its instrument, by pitch (instruments end notes by pitch), and
/// when each one ends. A note can end long after its clip, when the clip itself is no longer looked
/// at. Never allocates after it is made.
pub(crate) struct ClipNotes {
    pitches: Vec<u8>,
    ends: [Option<NoteEnd>; PITCHES],
}

impl ClipNotes {
    pub(crate) fn new() -> Self {
        Self { pitches: Vec::with_capacity(PITCHES), ends: [None; PITCHES] }
    }

    pub(crate) fn pitches(&self) -> &[u8] {
        &self.pitches
    }

    pub(crate) fn clear(&mut self) {
        self.pitches.clear();
        self.ends = [None; PITCHES];
    }

    fn end(&self, pitch: u8) -> Option<NoteEnd> {
        self.ends.get(usize::from(pitch)).copied().flatten()
    }

    fn hold(&mut self, pitch: u8, end: NoteEnd) {
        if let Some(e) = self.ends.get_mut(usize::from(pitch)) {
            if e.is_none() {
                self.pitches.push(pitch);
            }
            *e = Some(end);
        }
    }

    fn release(&mut self, pitch: u8) {
        if let Some(e) = self.ends.get_mut(usize::from(pitch))
            && e.take().is_some()
        {
            self.pitches.retain(|p| *p != pitch);
        }
    }
}

/// MIDI Real-Time Properties (non-destructive velocity, transpose, duration and delay).
#[derive(Clone, Copy)]
struct RealTime {
    velocity: i64,
    transpose: i64,
    duration: f64,
    delay: i64,
}

impl RealTime {
    fn of(s: &Session, t: &Track) -> Self {
        if s.edit.values.is_empty() {
            return Self { velocity: 0, transpose: 0, duration: 1.0, delay: 0 };
        }
        let rtp = |name: &str, d: f64| Key::new(format_args!("rtp.{}.{name}", t.id.0)).map_or(d, |k| s.edit.value(k.as_str(), d));
        Self {
            velocity: rtp("velocity", 0.0).clamp(-127.0, 127.0) as i64,
            transpose: rtp("transpose", 0.0).clamp(-127.0, 127.0) as i64,
            duration: rtp("duration", 100.0).clamp(1.0, 1000.0) / 100.0,
            delay: rtp_delay(s, t.id),
        }
    }

    /// `n` as it plays.
    fn play(&self, n: &Note) -> Note {
        let mut n = *n;
        n.velocity = (i64::from(n.velocity) + self.velocity).clamp(1, 127) as u8;
        n.pitch = (i64::from(n.pitch) + self.transpose).clamp(0, 127) as u8;
        n.length = ((n.length as f64 * self.duration) as i64).max(1);
        n.start = delayed_tick(n.start, self.delay);
        n
    }
}

/// Where the last note of the track's clips ends, which can be after the last clip. 0 without notes.
pub fn notes_end(s: &Session, t: &Track) -> Samples {
    let props = RealTime::of(s, t);
    let mut last: Samples = 0;
    for clip in t.clips().iter().filter(|c| !c.muted) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        let len = s.tempo.samples_to_ticks(clip.end(), s.sample_rate).saturating_sub(base);
        let end = sequence.notes.iter().map(|n| props.play(n)).filter(|n| n.start < len).map(|n| n.start.saturating_add(n.length)).max();
        last = last.max(end.map_or(0, |e| s.tempo.tick_to_samples(base.saturating_add(e), s.sample_rate)));
    }
    if last > 0 { last.saturating_add(midi_offset(s, t)).max(0) } else { 0 }
}

/// Shorten `n`, a note of a clip on `t`, so that it plays no further than `tick` (both in ticks from
/// the clip's start), whatever the track's Real-Time Properties make of its length and place.
pub fn end_note_at(s: &Session, t: &Track, n: &mut Note, tick: i64) {
    let props = RealTime::of(s, t);
    let played = props.play(n);
    if played.start < tick && played.start.saturating_add(played.length) > tick {
        n.length = (((tick - played.start) as f64 / props.duration) as i64).clamp(1, n.length.max(1));
    }
}

/// End `pitch` at `at` in the block, unless a live key holds it (its own release ends it then).
fn release_note(inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes, pitch: u8, at: usize) {
    if live.holds(pitch) {
        live.clip_off_held_back(pitch, at);
    } else {
        inst.plugin.note_off(at, pitch);
    }
    notes.release(pitch);
}

/// Strike the notes that still sound at `pos` although their clip ended there or before, unless a
/// later note of the same pitch took over.
fn chase_past_clips(s: &Session, t: &Track, pos: Samples, props: RealTime, inst: &mut PluginSlot, notes: &mut ClipNotes) {
    let sr = s.sample_rate;
    let pos_tick = s.tempo.samples_to_ticks(pos, sr);
    let mut ringing: [Option<(u8, NoteEnd)>; PITCHES] = [None; PITCHES];
    for clip in t.clips().iter().filter(|c| !c.muted && c.start <= pos) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        for n in &sequence.notes {
            let n = props.play(n);
            let start = base.saturating_add(n.start);
            let tick = start.saturating_add(n.length);
            // By tick first, one tick wider so rounding never drops a note: of all the notes before
            // `pos`, only one that may still sound, or may have taken over from one, is converted.
            let taken = ringing.get(usize::from(n.pitch)).is_some_and(Option::is_some);
            if start > pos_tick.saturating_add(1) || (tick < pos_tick && !taken) {
                continue;
            }
            let on = s.tempo.tick_to_samples(start, sr);
            if on > pos || on >= clip.end() {
                continue;
            }
            let past = clip.end() <= pos && on < pos && s.tempo.tick_to_samples(tick, sr) > pos;
            if let Some(r) = ringing.get_mut(usize::from(n.pitch)) {
                *r = past.then_some((n.velocity, NoteEnd { clip: clip.id, tick, past_clip: true }));
            }
        }
    }
    for (pitch, r) in (0u8..).zip(ringing) {
        if let Some((velocity, end)) = r {
            inst.plugin.note_on(0, pitch, velocity);
            notes.hold(pitch, end);
        }
    }
}

/// Send note on/offs and controllers for MIDI clips overlapping the block. With `chase` (the
/// first block after a start or seek), notes already sounding at `pos` are struck at the block
/// start too, so a chord that began before a seek is heard rather than skipped until the next one.
///
/// `live` holds the notes played live on the same instrument. Instruments end notes by pitch, so
/// a clip note-off is not sent while a live key holds that pitch: the key's own release ends it.
/// A note-off held back that way is told to `live`: when the key goes up earlier in the same
/// block, the note still lasts until the clip's note-off.
///
/// A note that starts in its clip sounds for its whole length, also when the clip ends first. The
/// next note of the same pitch from another clip ends it.
// The block, the instrument, its held and live notes, and whether this block chases: one call per
// block from `render_instrument`, so a struct would only repack these.
#[allow(clippy::too_many_arguments)]
pub(crate) fn schedule_notes(
    s: &Session,
    t: &Track,
    pos: Samples,
    frames: usize,
    inst: &mut PluginSlot,
    notes: &mut ClipNotes,
    live: &mut LiveNotes,
    chase: bool,
) {
    let sr = s.sample_rate;
    // MIDI Track Offsets: the track's notes sound `offset` samples later (earlier if negative), so
    // the block looks that far back into the clips.
    let offset = midi_offset(s, t);
    let pos = pos.saturating_sub(offset);
    let end = pos.saturating_add(frames as i64);
    let props = RealTime::of(s, t);
    if chase {
        chase_past_clips(s, t, pos, props, inst, notes);
    }
    for clip in t.clips() {
        if clip.muted {
            continue;
        }
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        // A note that ends with its clip has its note-off on the first sample after the clip, so a
        // block starting exactly there still looks at it.
        if !clip.range().overlaps(&Range { start: pos, end }) && clip.end() != pos {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        // The block in clip ticks, one tick wider on each side so rounding never drops an event.
        let near = s.tempo.samples_to_ticks(pos, sr).saturating_sub(base).saturating_sub(1)
            ..=s.tempo.samples_to_ticks(end, sr).saturating_sub(base).saturating_add(1);
        for n in &sequence.notes {
            let n = props.play(n);
            // A note whose on and off both fall outside the block sends nothing: skip it before
            // converting its positions, so a long sequence costs a comparison per note per block.
            if n.start > *near.end() || n.start.saturating_add(n.length) < *near.start() {
                continue;
            }
            let on = s.tempo.tick_to_samples(base.saturating_add(n.start), sr);
            let tick = base.saturating_add(n.start).saturating_add(n.length);
            let off = s.tempo.tick_to_samples(tick, sr);
            if on >= clip.end() {
                continue;
            }
            let note_end = NoteEnd { clip: clip.id, tick, past_clip: off > clip.end() };
            if (on >= pos && on < end) || (chase && on < pos && off > pos && clip.end() > pos) {
                let at = usize::try_from(on - pos).unwrap_or(0);
                // A note still ringing past the end of another clip stops here, so that its own end
                // can't cut this one.
                if let Some(old) = notes.end(n.pitch).filter(|e| e.past_clip && e.clip != clip.id) {
                    let old_off = s.tempo.tick_to_samples(old.tick, sr).saturating_sub(pos);
                    release_note(inst, notes, live, n.pitch, at.min(usize::try_from(old_off).unwrap_or(0)));
                }
                inst.plugin.note_on(at, n.pitch, n.velocity);
                notes.hold(n.pitch, note_end);
            } else if on < pos && off > pos && notes.end(n.pitch).is_some_and(|e| e.clip == clip.id) {
                // The clip or the note may have been edited since the note began.
                notes.hold(n.pitch, note_end);
            }
            if !note_end.past_clip && off >= pos && off < end {
                release_note(inst, notes, live, n.pitch, usize::try_from(off - pos).unwrap_or(0));
            }
        }
        // Events before tick 0 are what a start trim hid: they don't play.
        for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
            let tick = delayed_tick(c.tick, props.delay);
            if !near.contains(&tick) {
                continue;
            }
            let at = s.tempo.tick_to_samples(base.saturating_add(tick), sr);
            if at >= pos && at < end && at < clip.end() {
                inst.plugin.midi(usize::try_from(at - pos).unwrap_or(0), ctrl_message(c.kind, c.value, props.transpose));
            }
        }
    }
    // The notes that outlast their clips. By tick first: only the ones ending about now are converted.
    let last = s.tempo.samples_to_ticks(end, sr).saturating_add(1);
    for pitch in 0..PITCHES as u8 {
        let Some(e) = notes.end(pitch).filter(|e| e.tick <= last) else { continue };
        let off = s.tempo.tick_to_samples(e.tick, sr);
        if off < end {
            release_note(inst, notes, live, pitch, usize::try_from(off - pos).unwrap_or(0));
        }
    }
}

/// A controller event as a MIDI 1.0 message on channel 1 (where the notes go), with `transpose`
/// applied to a poly-pressure key.
fn ctrl_message(kind: CtrlKind, value: i32, transpose: i64) -> [u8; 3] {
    let v7 = value.clamp(0, 127) as u8;
    match kind {
        CtrlKind::Cc(n) => [0xB0, n & 0x7F, v7],
        CtrlKind::PitchBend => {
            let v = value.saturating_add(8192).clamp(0, 16383);
            [0xE0, (v & 0x7F) as u8, (v >> 7) as u8]
        }
        CtrlKind::ChannelPressure => [0xD0, v7, 0],
        CtrlKind::PolyPressure(k) => [0xA0, (i64::from(k) + transpose).clamp(0, 127) as u8, v7],
        CtrlKind::Program => [0xC0, v7, 0],
    }
}

/// Before an instrument plays from `pos`: reset its controllers, then send each one the last value
/// it had on this track before `pos`. Returns the control changes that were given a value, bit
/// `n` for CC `n`.
pub(crate) fn chase_controllers(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot) -> u128 {
    inst.plugin.midi(0, [0xB0, 121, 0]);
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
        for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
            let slot = match c.kind {
                CtrlKind::Cc(n) => usize::from(n & 0x7F),
                CtrlKind::PitchBend => BEND,
                CtrlKind::ChannelPressure => PRESSURE,
                CtrlKind::Program => PROGRAM,
                CtrlKind::PolyPressure(_) => continue,
            };
            let at = s.tempo.tick_to_samples(base.saturating_add(delayed_tick(c.tick, delay)), sr);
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
            inst.plugin.midi(0, ctrl_message(kind, value, 0));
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
