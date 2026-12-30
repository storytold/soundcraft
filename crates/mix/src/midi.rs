use super::clips::Key;
use super::instances::is_third_party;
use super::live_midi::LiveNotes;
use super::parts::Offered;
use super::strip::{PluginSlot, Strip};
use super::{Clip, ClipContent, CtrlKind, Range, SampleSource, Samples, Session, SourceAudio, Track, TrackId};
use std::sync::Arc;

/// The edit value that holds the global MIDI playback offset, in samples: added to every MIDI and
/// instrument track's own MIDI Track Offset.
pub const GLOBAL_MIDI_OFFSET: &str = "midi.offset.global";

/// The global MIDI playback offset is kept within this many samples either way.
pub const GLOBAL_MIDI_OFFSET_LIMIT: i64 = 10_000;

/// How late the track's MIDI plays, in samples: its MIDI Track Offset (`midi.offset.<id>` in the
/// edit values) plus the global MIDI playback offset ([`GLOBAL_MIDI_OFFSET`]). Looked up without
/// formatting the key, since this runs on the audio thread every block. The plug-in path and the
/// external MIDI output both shift the track's clip events by it.
pub fn midi_offset(s: &Session, t: &Track) -> i64 {
    const PREFIX: &str = "midi.offset.";
    let track = s
        .edit
        .values
        .range::<str, _>((std::ops::Bound::Included(PREFIX), std::ops::Bound::Unbounded))
        .take_while(|(k, _)| k.starts_with(PREFIX))
        .find(|(k, _)| k.get(PREFIX.len()..).and_then(|id| id.parse::<u64>().ok()) == Some(t.id.0))
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
        .map_or(0, |v| v as i64);
    track.saturating_add(s.edit.value(GLOBAL_MIDI_OFFSET, 0.0) as i64)
}

/// One event a track's MIDI clips play, at clip-time samples: before the track's MIDI Track
/// Offset ([`midi_offset`]) moves it. Real-Time Properties are already applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipEvent {
    /// A note that starts at `on` and ends at `off` (cut at its clip's end).
    Note { on: Samples, off: Samples, pitch: u8, velocity: u8 },
    /// A controller, pitch bend, pressure or program change at `at` (`tick` ticks from the
    /// session start), as a MIDI 1.0 message on channel 1. Program change and channel pressure use
    /// only the first two bytes.
    Ctrl { at: Samples, tick: i64, message: [u8; 3] },
}

/// Which events [`walk_clips`] reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    All,
    Notes,
    Controllers,
}

/// Walk the events of `t`'s unmuted MIDI clips that touch the clip-time window `[from, to)`:
/// every note whose start or end falls inside it or that is sounding at `from` (one
/// [`ClipEvent::Note`] each, carrying both positions) and every controller inside it. The
/// instrument plug-in path and the external MIDI output both read clips through this, so they
/// play the same notes. Does not allocate.
pub fn clip_events(s: &Session, t: &Track, from: Samples, to: Samples, mut f: impl FnMut(ClipEvent)) {
    walk_clips(s, t, from, to, Part::All, |event, _| f(event));
}

/// [`clip_events`], of one kind of event only when `part` asks for it. `f` also gets the MIDI
/// channel of the clip's note or controller: the instrument plays on it, the external output
/// routes by its own channel.
fn walk_clips(s: &Session, t: &Track, from: Samples, to: Samples, part: Part, mut f: impl FnMut(ClipEvent, u8)) {
    let sr = s.sample_rate;
    for clip in t.clips() {
        if clip.muted {
            continue;
        }
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        // A note-off clamped to the clip end falls on the first sample after the
        // clip, so a window starting exactly there still releases its notes.
        if !clip.range().overlaps(&Range { start: from, end: to }) && clip.end() != from {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        // MIDI Real-Time Properties (non-destructive velocity/transpose/duration/delay).
        let rtp = |name: &str, d: f64| Key::new(format_args!("rtp.{}.{name}", t.id.0)).map_or(d, |k| s.edit.value(k.as_str(), d));
        let (dv, dp) = if s.edit.values.is_empty() {
            (0i64, 0i64)
        } else {
            (rtp("velocity", 0.0).clamp(-127.0, 127.0) as i64, rtp("transpose", 0.0).clamp(-127.0, 127.0) as i64)
        };
        let dur = rtp_duration(s, t.id);
        let delay = rtp_delay(s, t.id);
        // The window in clip ticks, one tick wider on each side so rounding never drops an event.
        let near = s.tempo.samples_to_ticks(from, sr).saturating_sub(base).saturating_sub(1)
            ..=s.tempo.samples_to_ticks(to, sr).saturating_sub(base).saturating_add(1);
        let notes = if part == Part::Controllers { &[][..] } else { sequence.notes.as_slice() };
        for n0 in notes {
            let mut n = *n0;
            n.velocity = (i64::from(n.velocity) + dv).clamp(1, 127) as u8;
            n.pitch = (i64::from(n.pitch) + dp).clamp(0, 127) as u8;
            n.length = ((n.length as f64 * dur) as i64).max(1);
            n.start = delayed_tick(n.start, delay);
            // A note whose on and off both fall outside the window sends nothing: skip it before
            // converting its positions, so a long sequence costs a comparison per note per block.
            if n.start > *near.end() || n.start.saturating_add(n.length) < *near.start() {
                continue;
            }
            let on = event_sample(s, clip, base.saturating_add(n.start));
            let off = s.tempo.tick_to_samples(base.saturating_add(n.start).saturating_add(n.length), sr).min(clip.end());
            if on >= clip.end() {
                continue;
            }
            // A note sounding at `from` is reported too, so a player that starts there can
            // strike it (the instrument's chase after a start or seek).
            if (on >= from && on < to) || (off >= from && off < to) || (on < from && off > from) {
                f(ClipEvent::Note { on, off, pitch: n.pitch, velocity: n.velocity }, n.channel);
            }
        }
        // Events before tick 0 are what a start trim hid: they don't play.
        let ctrls = if part == Part::Notes { &[][..] } else { sequence.ctrls.as_slice() };
        for c in ctrls.iter().filter(|c| c.tick >= 0) {
            let tick = delayed_tick(c.tick, delay);
            if !near.contains(&tick) {
                continue;
            }
            let tick = base.saturating_add(tick);
            let at = event_sample(s, clip, tick);
            if at >= from && at < to && at < clip.end() {
                f(ClipEvent::Ctrl { at, tick, message: ctrl_message(c.kind, c.value, dp) }, c.channel);
            }
        }
    }
}

/// The track's MIDI Real-Time Properties duration (`rtp.<id>.duration` in the edit values, in
/// percent), as a factor for its notes' lengths.
fn rtp_duration(s: &Session, track: super::TrackId) -> f64 {
    if s.edit.values.is_empty() {
        return 1.0;
    }
    Key::new(format_args!("rtp.{}.duration", track.0)).map_or(100.0, |k| s.edit.value(k.as_str(), 100.0)).clamp(1.0, 1000.0) / 100.0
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

/// The sample where `clip` plays an event at `tick` (from the session start): never before the clip's
/// own start. A clip that starts between two ticks counts its ticks from the nearest one. When that is
/// the one before, a block that starts in between would miss what the clip begins with.
fn event_sample(s: &Session, clip: &Clip, tick: i64) -> Samples {
    s.tempo.tick_to_samples(tick, s.sample_rate).max(clip.start)
}

/// Send note on/offs and controllers for MIDI clips overlapping the block, each on the MIDI channel
/// of the clip's note or controller. With `chase` (the first block after a start or seek), notes
/// already sounding at `pos` are struck at the block start too, so a chord that began before a
/// seek is heard rather than skipped until the next one.
///
/// `held` has a bit per pitch and channel for the notes sounding at the block's end (a hosted
/// instrument keeps its channels apart; any other has them all on the first). `live` holds the
/// notes played live on the same instrument, on its first channel. Instruments end notes by
/// pitch, so a clip note-off there is not sent while a live key holds that pitch: the key's own
/// release ends it. A note-off held back that way is told to `live`: when the key goes up earlier
/// in the same block, the note still lasts until the clip's note-off. `live` is also told where in
/// the block the clips strike and end pitches on that channel, so a key that goes up before a clip
/// strikes its pitch still ends its own note.
// The block, the instrument, its held and live notes, and whether this block chases: one call per
// block from `render_instrument`, so a struct would only repack these.
#[allow(clippy::too_many_arguments)]
pub(crate) fn schedule_notes(
    s: &Session,
    t: &Track,
    pos: Samples,
    frames: usize,
    inst: &mut PluginSlot,
    held: &mut [u128; 16],
    live: &mut LiveNotes,
    chase: bool,
) {
    let multichannel = is_third_party(&inst.id);
    // MIDI Track Offsets: the track's notes sound `offset` samples later (earlier if negative), so
    // the block looks that far back into the clips.
    let pos = pos.saturating_sub(midi_offset(s, t));
    let end = pos.saturating_add(frames as i64);
    let frame = |at: Samples| usize::try_from(at - pos).unwrap_or(0);
    // Offsets can arrive out of order when clips overlap. Keep the final event by
    // sample for the block-end bitmap, with a later traversal event winning ties.
    let mut latest = [[0usize; 128]; 16];
    // The notes held since the last block that the clips still have sounding at its start.
    let before = *held;
    let mut covered = [0u128; 16];
    // Passes over all the clips on one sample, so overlapping clips keep the order too:
    // note-offs, then controllers and Program Change, then note-ons. An instrument reads a
    // controller when a note starts, so it must come first; before a note-off it would be applied
    // to the note it is about to release (a pedal down would sustain it). A last pass sends the
    // pedal down that falls on the end tick of a note struck and released on one sample.
    for pass in 0..4 {
        let part = if pass % 2 == 0 { Part::Notes } else { Part::Controllers };
        walk_clips(s, t, pos, end, part, |event, channel| {
            if channel >= 16 {
                return;
            }
            let held_channel = if multichannel { usize::from(channel) } else { 0 };
            match event {
                ClipEvent::Note { on, off, pitch, velocity } => {
                    // A note whose ends round to one sample (a high tempo at a low sample rate) is
                    // struck and released together in the note-on pass: its note-off cannot come
                    // first, or the note would stay held.
                    let instant = off <= on;
                    if pass == 0
                        && on < pos
                        && off >= pos
                        && let Some(covered) = covered.get_mut(held_channel)
                    {
                        *covered |= 1u128 << pitch;
                    }
                    let off_here = off >= pos && off < end;
                    if pass == 2 && ((on >= pos && on < end) || (chase && on < pos && off > pos)) {
                        let at = frame(on);
                        inst.plugin.note_on_channel(at, channel, pitch, velocity);
                        if held_channel == 0 {
                            live.clip_note(pitch, at, true);
                        }
                        if instant {
                            end_clip_note(inst, live, held_channel, channel, pitch, at);
                        }
                        update_clip_held(&mut latest, held, held_channel, pitch, at, !instant);
                    }
                    if pass == 0 && off_here && !instant {
                        let at = frame(off);
                        end_clip_note(inst, live, held_channel, channel, pitch, at);
                        update_clip_held(&mut latest, held, held_channel, pitch, at, false);
                    }
                }
                ClipEvent::Ctrl { at, tick, message } => {
                    // A pedal down on the tick where such a note ends comes after the note's
                    // note-off (pass 3), not before its note-on: the pedal must not sustain it.
                    if (pass == 3) == follows_instant_note(s, t, message, tick, multichannel.then_some(channel)) {
                        inst.plugin.midi(frame(at), on_channel(message, channel));
                        if held_channel == 0 {
                            live.clip_controller(message, frame(at));
                        }
                    }
                }
            }
        });
        if pass == 0 {
            release_lost(inst, held, live, before, covered);
            let ([before, ..], [covered, ..]) = (before, covered);
            live.set_clip_start(pitches(before & covered));
        }
    }
}

/// End a clip's note at sample `at` of the block. On the first channel (`held_channel` 0) a pitch a
/// live key holds is left to that key, and `live` is told either way.
fn end_clip_note(inst: &mut PluginSlot, live: &mut LiveNotes, held_channel: usize, channel: u8, pitch: u8, at: usize) {
    if held_channel == 0 && live.holds(pitch) {
        live.clip_off_held_back(pitch, at);
        return;
    }
    inst.plugin.note_off_channel(at, channel, pitch);
    if held_channel == 0 {
        live.clip_note(pitch, at, false);
    }
}

/// End the notes held `before` the block that no clip has sounding at its start (`covered`). The
/// track's offset, or an edit, moved the block past their note-off, which will not be played.
fn release_lost(inst: &mut PluginSlot, held: &mut [u128; 16], live: &LiveNotes, before: [u128; 16], covered: [u128; 16]) {
    for (channel, ((held, before), covered)) in (0u8..).zip(held.iter_mut().zip(before).zip(covered)) {
        let lost = before & !covered;
        *held &= !lost;
        for pitch in (0..128u8).filter(|pitch| lost & (1u128 << pitch) != 0) {
            // A live key that holds the pitch keeps it, and ends it where it goes up.
            if channel != 0 || !live.holds(pitch) {
                inst.plugin.note_off_channel(0, channel, pitch);
            }
        }
    }
}

/// The track's offset moved the clips under the playhead: end what no clip has sounding at the new place, before
/// [`chase_controllers`] sends the controllers of that place. A pedal that is down there would hold those notes.
pub(crate) fn release_moved(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot, held: &mut [u128; 16], live: &mut LiveNotes) {
    let multichannel = is_third_party(&inst.id);
    let pos = pos.saturating_sub(midi_offset(s, t));
    let mut covered = [0u128; 16];
    walk_clips(s, t, pos, pos.saturating_add(1), Part::Notes, |event, channel| {
        if let ClipEvent::Note { on, off, pitch, .. } = event
            && channel < 16
            && on < pos
            && off >= pos
            && let Some(covered) = covered.get_mut(if multichannel { usize::from(channel) } else { 0 })
        {
            *covered |= 1u128 << pitch;
        }
    });
    let before = *held;
    release_lost(inst, held, live, before, covered);
    // A live key or an audition that keeps one of them may let go in this block, and ends it then.
    tell_clip_notes(held, live);
}

/// Tell `live` which pitches the clips hold on the channel it plays.
pub(crate) fn tell_clip_notes(held: &[u128; 16], live: &mut LiveNotes) {
    let [first, ..] = *held;
    live.set_clip_notes(pitches(first));
}

/// The pitches of a bit per pitch.
fn pitches(bits: u128) -> impl Iterator<Item = u8> {
    (0..128u8).filter(move |note| bits & (1u128 << note) != 0)
}

fn update_clip_held(latest: &mut [[usize; 128]; 16], held: &mut [u128; 16], channel: usize, pitch: u8, offset: usize, sounding: bool) {
    let Some(previous) = latest.get_mut(channel).and_then(|keys| keys.get_mut(usize::from(pitch))) else { return };
    let Some(held) = held.get_mut(channel) else { return };
    if offset >= *previous {
        *previous = offset;
        let bit = 1u128 << pitch;
        *held = (*held & !bit) | if sounding { bit } else { 0 };
    }
}

/// Whether the controller `message` at the tick `abs` (from the session start) goes out after the
/// other controllers and the note-ons of its sample: a pedal down on the tick where a note struck
/// and released on one sample ends ([`instant_note`], on `channel` when that is given).
fn follows_instant_note(s: &Session, t: &Track, message: [u8; 3], abs: i64, channel: Option<u8>) -> bool {
    let pedal_down = message[0] & 0xF0 == 0xB0 && message[1] == 64 && message[2] >= 64;
    pedal_down && instant_note(s, t, channel, |start, stop| start < abs && abs <= stop)
}

/// Whether the clips of `t` have a note struck and released on one sample (see [`schedule_notes`])
/// whose start and end ticks (from the session start) `ticks` picks, on `channel` when that is given.
fn instant_note(s: &Session, t: &Track, channel: Option<u8>, ticks: impl Fn(i64, i64) -> bool) -> bool {
    let sr = s.sample_rate;
    let (dur, delay) = (rtp_duration(s, t.id), rtp_delay(s, t.id));
    t.clips().iter().filter(|c| !c.muted).any(|c| {
        let ClipContent::Midi { sequence } = &c.content else { return false };
        let base = s.tempo.samples_to_ticks(c.start, sr);
        sequence.notes.iter().filter(|n| channel.is_none_or(|channel| n.channel == channel)).any(|n| {
            let start = base.saturating_add(delayed_tick(n.start, delay));
            let stop = start.saturating_add(((n.length as f64 * dur) as i64).max(1));
            ticks(start, stop) && event_sample(s, c, start) < c.end() && s.tempo.tick_to_samples(stop, sr).min(c.end()) <= event_sample(s, c, start)
        })
    })
}

/// A controller event as a MIDI 1.0 message on channel 1, with `transpose`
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

/// A channel-1 `message` ([`ctrl_message`]) on `channel` (0 to 15).
fn on_channel(mut message: [u8; 3], channel: u8) -> [u8; 3] {
    message[0] |= channel & 0x0F;
    message
}

const BEND: usize = 128;
const PRESSURE: usize = 129;
const PROGRAM: usize = 130;
const PROGRAM_BANK_MSB: usize = 131;
const PROGRAM_BANK_LSB: usize = 132;
pub(crate) const CHASE_PER_CHANNEL: usize = PROGRAM_BANK_LSB + 1;
const CHASE_SLOTS: usize = 16 * CHASE_PER_CHANNEL;

/// Set in [`ChaseEvent::order`] of an event that playback sends after the others of its sample
/// ([`follows_instant_note`]).
const AFTER_NOTES: usize = 1 << (usize::BITS - 1);

#[derive(Clone, Copy, Default)]
pub(crate) struct ChaseEvent {
    time: i64,
    order: usize,
    message: [u8; 3],
}

/// Whether a channel that keeps its controller state takes this event again. Program change,
/// bank select, data entry and channel mode messages (CC 120 and up) could change a patch or cut notes.
pub(crate) fn replays_without_reset(kind: CtrlKind) -> bool {
    match kind {
        CtrlKind::PitchBend | CtrlKind::ChannelPressure => true,
        CtrlKind::Cc(n) => !matches!(n & 0x7F, 0 | 6 | 32 | 38 | 96..=101 | 120..),
        CtrlKind::PolyPressure(_) | CtrlKind::Program => false,
    }
}

/// The last value each control change, pitch bend, channel pressure and program change had on
/// `t` before the clip-time position `pos`, as channel-1 messages: control changes in number
/// order (so bank select, CC 0 and 32, comes before the program), then bend, pressure and
/// program. A controller with no event before `pos` sends nothing, and the channel-mode
/// messages (CC 120-127) are never chased. Each value comes with the clip-time position of the
/// event that set it, so tracks sharing a channel can keep the latest one. Returns the control
/// changes that were given a value, bit `n` for CC `n`.
pub fn chase_events(s: &Session, t: &Track, pos: Samples, mut f: impl FnMut(Samples, [u8; 3])) -> u128 {
    const BEND: usize = 128;
    const PRESSURE: usize = 129;
    const PROGRAM: usize = 130;
    // MIDI Real-Time Properties: the delay moves the track's controllers as it does when they
    // are played (`clip_events`), so a value is in the past here when it was already sent.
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
                // Channel-mode messages (All Sound Off, Reset All Controllers, All Notes Off…)
                // are not values to restore, and sent in number order they would wipe the rest.
                CtrlKind::Cc(n) if n & 0x7F >= 120 => continue,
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
            f(at, ctrl_message(kind, value, 0));
            if slot < 128 {
                sent |= 1u128 << slot;
            }
        }
    }
    sent
}

/// Whether Reset All Controllers clears the value of this slot of [`ChaseEvent`]s (pitch bend,
/// channel pressure, mod wheel, expression and the pedals), as opposed to volume, pan and the like.
pub(crate) fn cleared_by_reset(slot: usize) -> bool {
    matches!(slot, BEND | PRESSURE | 1 | 11 | 64..=69)
}

/// The value Reset All Controllers gives a slot that it clears ([`cleared_by_reset`]).
fn default_message(slot: usize) -> Option<[u8; 3]> {
    cleared_by_reset(slot).then_some(match slot {
        BEND => [0xE0, 0, 64],
        PRESSURE => [0xD0, 0, 0],
        11 => [0xB0, 11, 127],
        cc => [0xB0, cc as u8, 0],
    })
}

pub(crate) fn chase_slot(kind: CtrlKind) -> Option<usize> {
    match kind {
        CtrlKind::Cc(n) => Some(usize::from(n & 0x7F)),
        CtrlKind::PitchBend => Some(BEND),
        CtrlKind::ChannelPressure => Some(PRESSURE),
        CtrlKind::Program => Some(PROGRAM),
        CtrlKind::PolyPressure(_) => None,
    }
}

/// Why [`chase_controllers`] sends the controllers again.
pub(crate) enum Chase {
    /// These channels start anew, bit `n` for channel `n + 1`.
    Reset(u16),
    /// Live input's channel needs a reset during an offset move. Keep sounding clip notes.
    RestoreAfterMove,
    /// The clips moved under the notes that sound. This is the first clip-time sample the old offset would have
    /// played next. Replay ordinary controllers and bends, restoring defaults for values that are ahead again or
    /// cleared by a skipped reset.
    Moved(Samples),
}

/// Reconcile the clip controllers at `pos`. Channels specified by [`Chase::Reset`] receive a
/// reset, then their latest values and recorded resets in playback order (on one sample too, see
/// [`follows_instant_note`]). Shared or omni
/// receivers therefore hear the latest event regardless of its MIDI channel.
///
/// A hosted instrument's other channels are not reset, but their latest bend, channel pressure and
/// ordinary controllers are sent again (those after the channel's last recorded reset): live input
/// plays on the first channel only, and a receiver that shares its controllers across channels
/// would otherwise keep the live value over what the clips set there.
///
/// The volume and the pan that a live source that is gone had set go back to MIDI's defaults
/// right after the reset ([`LiveNotes::restore_defaults`]), unless the clips give the first
/// channel a value for them: the replay follows, so a receiver that shares them ends on the
/// clips' value.
pub(crate) fn chase_controllers(
    s: &Session,
    t: &Track,
    pos: Samples,
    inst: &mut PluginSlot,
    last: &mut Vec<ChaseEvent>,
    why: Chase,
    live: &mut LiveNotes,
) {
    let multichannel = is_third_party(&inst.id);
    let (channels, played_to) = match why {
        Chase::Reset(channels) => (channels, None),
        Chase::RestoreAfterMove => (1, None),
        Chase::Moved(played_to) => (0, Some(played_to)),
    };
    let restoring_after_move = matches!(why, Chase::RestoreAfterMove);
    let reset = if multichannel { channels } else { channels & 1 };
    // Channels that keep their state: a hosted instrument's others, and all of them after a move.
    let kept = if multichannel || played_to.is_some() { !channels } else { 0 };
    // During a move a built-in instrument has one set of resettable controllers, including the
    // reset itself. A value from any clip channel can keep a shared controller from defaulting.
    let state_channel = |channel, slot| if !multichannel && played_to.is_some() && (slot == 121 || cleared_by_reset(slot)) { 0 } else { channel };
    for channel in (0..16u8).filter(|channel| reset & (1 << channel) != 0) {
        inst.plugin.midi(0, [0xB0 | channel, 121, 0]);
    }
    let pos = pos.saturating_sub(midi_offset(s, t));
    last.clear();
    last.resize_with(CHASE_SLOTS, ChaseEvent::default);
    // MIDI Real-Time Properties: the delay moves the track's controllers as it does when they
    // are played (`schedule_notes`), so a value is in the past here when it was already sent.
    let delay = rtp_delay(s, t.id);
    let sr = s.sample_rate;
    let candidates = || {
        t.clips()
            .iter()
            .filter_map(|clip| {
                let ClipContent::Midi { sequence } = &clip.content else { return None };
                if clip.muted || clip.start >= pos {
                    return None;
                }
                let base = s.tempo.samples_to_ticks(clip.start, sr);
                let until = pos.min(clip.end());
                Some(sequence.ctrls.iter().filter_map(move |c| {
                    if c.tick < 0 || c.channel >= 16 {
                        return None;
                    }
                    // A live controller restore during a move still has clip notes to preserve.
                    if restoring_after_move && matches!(c.kind, CtrlKind::Cc(n) if matches!(n & 0x7F, 120 | 123..=127)) {
                        return None;
                    }
                    // A reset is recorded for the filter below, not sent again.
                    if kept & (1 << c.channel) != 0 && !replays_without_reset(c.kind) && chase_slot(c.kind) != Some(121) {
                        return None;
                    }
                    let tick = base.saturating_add(delayed_tick(c.tick, delay));
                    let at = event_sample(s, clip, tick);
                    (at < until).then_some((c, tick, at))
                }))
            })
            .flatten()
            .enumerate()
    };
    const HOLDING_PEDALS: [usize; 3] = [64, 66, 69];
    let mut skipped_pedal_ups = [[false; HOLDING_PEDALS.len()]; 16];
    // Without such a note no pedal down is sent late: asked once, not for every pedal down.
    let has_instant_notes = instant_note(s, t, None, |_, _| true);
    for (order, (c, tick, at)) in candidates() {
        let Some(slot) = chase_slot(c.kind) else { continue };
        let channel = usize::from(state_channel(c.channel, slot));
        if played_to.is_some_and(|from| from <= at)
            && let Some(pedals) = skipped_pedal_ups.get_mut(channel)
        {
            for (lifted, pedal) in pedals.iter_mut().zip(HOLDING_PEDALS) {
                *lifted |= slot == 121 || (slot == pedal && c.value < 64);
            }
        }
        let index = channel * CHASE_PER_CHANNEL + slot;
        let message = ctrl_message(c.kind, c.value, 0);
        // Playback would have sent what the move skipped by now, after what live input set before.
        if played_to.is_some_and(|from| from <= at) && (c.channel == 0 || !multichannel) {
            live.clip_controller(message, 0);
        }
        let late = has_instant_notes && follows_instant_note(s, t, message, tick, multichannel.then_some(c.channel));
        let order = order.saturating_add(1) | if late { AFTER_NOTES } else { 0 };
        if let Some(event) = last.get_mut(index)
            && (event.order == 0 || (at, order) > (event.time, event.order))
        {
            *event = ChaseEvent { time: at, order, message: on_channel(message, c.channel) };
        }
    }
    for (channel, (row, pedals)) in
        last.as_chunks_mut::<CHASE_PER_CHANNEL>().0.iter_mut().zip(skipped_pedal_ups).enumerate().filter(|(ch, _)| kept & (1 << ch) != 0)
    {
        let reset = row.get_mut(121).map(std::mem::take).unwrap_or_default();
        if reset.order != 0 {
            // A reset the instrument already played cleared these older values. A skipped reset
            // owes the same defaults, sent individually so the channel keeps its other state.
            let skipped = played_to.is_some_and(|from| from <= reset.time);
            for (slot, event) in row.iter_mut().enumerate().filter(|(slot, _)| cleared_by_reset(*slot)) {
                // Live input may have set one that the clips have not.
                let set = event.order != 0 || channel == 0 && live.has_set(slot);
                if set && (event.time, event.order) < (reset.time, reset.order) {
                    *event = ChaseEvent::default();
                    if skipped && let Some(message) = default_message(slot) {
                        *event = ChaseEvent { message: on_channel(message, channel as u8), ..reset };
                    }
                }
            }
        }
        // If a pedal went down again, release the voices it was holding before restoring it.
        for (lifted, pedal) in pedals.into_iter().zip(HOLDING_PEDALS) {
            if lifted && row.get(pedal).is_some_and(|event| event.order != 0 && event.message[2] >= 64) {
                inst.plugin.midi(0, [0xB0 | channel as u8, pedal as u8, 0]);
            }
        }
    }
    // A controller whose first value is ahead again gets its default before the replay.
    for clip in played_to.iter().flat_map(|_| t.clips()).filter(|clip| !clip.muted) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let ahead = pos..played_to.unwrap_or(pos).min(clip.end());
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        for c in sequence.ctrls.iter().filter(|c| c.tick >= 0 && c.channel < 16) {
            let Some((slot, message)) = chase_slot(c.kind).and_then(|slot| Some((slot, default_message(slot)?))) else { continue };
            if let Some(event) = last.get_mut(usize::from(state_channel(c.channel, slot)) * CHASE_PER_CHANNEL + slot)
                && event.order == 0
                && ahead.contains(&event_sample(s, clip, base.saturating_add(delayed_tick(c.tick, delay))))
            {
                *event = ChaseEvent { time: i64::MIN, order: 1, message: on_channel(message, c.channel) };
            }
        }
    }
    // A newer Bank Select stays pending for the next Program Change. Recover the older
    // selection separately when it was overwritten, even when clips overlap in time.
    let mut needs_bank = [[false; 2]; 16];
    for (needed, slots) in needs_bank.iter_mut().zip(last.as_chunks::<CHASE_PER_CHANNEL>().0) {
        let Some(program) = slots.get(PROGRAM).filter(|program| program.order != 0) else { continue };
        for (needed, cc) in needed.iter_mut().zip([0, 32]) {
            *needed = slots.get(cc).is_some_and(|bank| bank.order != 0 && (bank.time, bank.order) > (program.time, program.order));
        }
    }
    if needs_bank.iter().flatten().any(|&needed| needed) {
        for (order, (c, _, at)) in candidates() {
            let (component, slot) = match c.kind {
                CtrlKind::Cc(0) => (0, PROGRAM_BANK_MSB),
                CtrlKind::Cc(32) => (1, PROGRAM_BANK_LSB),
                _ => continue,
            };
            let channel = usize::from(c.channel);
            if !needs_bank.get(channel).and_then(|parts| parts.get(component)).copied().unwrap_or(false) {
                continue;
            }
            let base = channel * CHASE_PER_CHANNEL;
            let Some(program) = last.get(base + PROGRAM).copied() else { continue };
            let order = order.saturating_add(1);
            if (at, order) < (program.time, program.order)
                && let Some(bank) = last.get_mut(base + slot)
                && (bank.order == 0 || at >= bank.time)
            {
                *bank = ChaseEvent { time: at, order, message: on_channel(ctrl_message(c.kind, c.value, 0), c.channel) };
            }
        }
    }
    last.retain(|event| event.order != 0);
    last.sort_unstable_by_key(|event| (event.time, event.order));
    // The controllers the clips give the first channel a value for (every channel of an
    // instrument that has one part).
    let from_clips = last.iter().fold(0u128, |sent, event| {
        let [status, cc, _] = event.message;
        if status & 0xF0 == 0xB0 && (status & 0x0F == 0 || !multichannel) { sent | 1u128 << cc } else { sent }
    });
    live.restore_defaults(from_clips, inst.plugin.as_mut());
    for event in last {
        inst.plugin.midi(0, event.message);
    }
}

pub(crate) fn chase_scratch() -> Vec<ChaseEvent> {
    Vec::with_capacity(CHASE_SLOTS)
}

/// Session audio shared with a sample-playing instrument.
pub(crate) struct PoolSample(pub(crate) Arc<SourceAudio>);

pub(crate) fn sample_source(audio: &Arc<SourceAudio>) -> Arc<dyn SampleSource> {
    Arc::new(PoolSample(Arc::clone(audio)))
}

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
pub(crate) fn sync_sample(track: TrackId, strip: &mut Strip, want: Option<&soundcraft_model::Insert>, s: &Session, offered: &mut Offered) {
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
        let shared = audio.map(|a| {
            offered.sample(track, a).unwrap_or_else(|| {
                offered.made_here();
                sample_source(a)
            })
        });
        inst.plugin.set_sample(shared.clone());
        offered.hand_back_sample(std::mem::replace(&mut strip.sample_source, shared));
    }
    strip.sample = audio.cloned();
}
