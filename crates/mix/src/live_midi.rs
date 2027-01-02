//! Live MIDI input: events from MIDI devices, played on the instruments of record-enabled and
//! input-monitored MIDI and instrument tracks (MIDI thru).
//!
//! The audio host fills [`crate::MixEngine::midi`] before each block. Notes reach the instrument
//! at their sample offset; the sustain pedal (CC 64) holds note-offs back until it is released.
//! Other controllers, pitch bend, aftertouch and program changes go to the instrument as they
//! are (`Plugin::midi`). Live input is folded onto the instrument's first MIDI channel, whatever
//! channel it came in on; clip notes and controllers keep their own channel. When the track stops
//! playing live input, the instrument's controllers go back to what the clips say.
//!
//! Every byte comes from a device and is not trusted: data bytes are masked to 7 bits, an
//! offset past the block is pulled into it, and anything that is not a channel message is
//! ignored.
//!
//! # Who holds a note
//!
//! Live notes all go to the instrument's first channel, so a track that listens to several
//! devices or channels sends them all to one instrument part. The strip still keeps the keys and the pedal of
//! every *owner* (an input port and a channel) apart: a pitch sounds until the last owner that
//! holds it lets go, and one owner's sustain pedal does not hold another's notes.
//!
//! A strip follows [`MAX_OWNERS`] owners at a time (an owner takes a place only while it holds a
//! key or its pedal). Further owners share the last place and act as one there: the first
//! release of a pitch among them ends it. That bound keeps the state a fixed size. While the
//! shared place is in use, an owner without a place of its own joins it even when another place
//! has come free, so an owner never holds keys in two places and its releases always find them.
//! Only the owners that put something into the shared place act on it: a release from a source
//! that never joined it, or the loss of a port that is not in it, leaves it alone.
//!
//! # Controllers
//!
//! The strip remembers the last value every owner gave each controller, the pitch bend, the
//! channel pressure and the program, and the order they came in. When an owner goes away (its
//! port lost input, or the track stopped listening to it) while the track keeps playing live
//! input, the instrument's controllers are set again from the clips and then from the owners
//! that are still there, oldest first: a bend left by a device that was unplugged does not
//! detune what another device plays, and a controller two devices had set goes back to the
//! value of the one that stays.
//!
//! That reset is MIDI's Reset All Controllers, which leaves the channel volume (CC 7) and the pan
//! (CC 10) as they are. So when the source that went away had set one of those two, and neither
//! the clips nor a source that is still there gives it a value, the instrument is sent the value
//! MIDI names as the default (volume 100, pan in the middle): a device that turned the volume
//! down to nothing and was unplugged does not leave the track silent. Other controllers the
//! reset leaves alone have no default to go back to, and stay. The default goes out right after
//! the reset and before the clips' values, and only when the clips give the first channel no
//! value: a hosted instrument that shares its controllers across channels ends on what a clip on
//! another channel set. That is why such a restore also sends the clips' latest pitch bend,
//! channel pressure and ordinary controllers of the other channels again (not their program
//! changes, bank selects or channel mode messages).
//!
//! [`MAX_LIVE_CTRLS`] such values are kept; past that the oldest is forgotten. The strip still
//! knows which ports and channels it forgot a value of: when one of them goes away the
//! controllers are set again all the same, and the forgotten one falls back to the clips' value.
//! It also knows that a forgotten program or bank is still the one the instrument plays, until
//! the clips choose another: a moved offset must not go over it.
//!
//! # Lost events
//!
//! The queues between a device and the engine are bounded. When one drops events, the host sets
//! the port's bit in [`crate::MixEngine::midi_lost`] ([`midi_port_bit`]) for the next block: the
//! notes and the pedal that port holds are released there, since their note-off may be among
//! what was lost. A key that is still down stays silent until it is played again.
//!
//! # Auditions
//!
//! The editor can sound a single note on one track's instrument (a piano-roll key, a fret), with
//! [`Audition`]s in [`crate::MixEngine::audition`]. They reach that track whether or not it is
//! record-enabled or monitored, and whatever its input listens to. The strip keeps the auditioned
//! pitches apart from the owners above: a device's release of the same pitch, or a clip's
//! note-off, does not end an auditioned note, and the track no longer listening to live input does
//! not either. Only the audition's own release does, or the instrument being silenced (a stop, a
//! seek). While stopped, the instrument keeps rendering for [`AUDITION_TAIL_SECS`] after the last
//! audition, so a released note rings out, and after that until it has been silent for
//! [`AUDITION_QUIET_SECS`], so a long release is not cut off, nor the reverb it feeds: what the
//! track's inserts and the main output still sound counts too ([`LiveNotes::hear`]). Whenever an
//! audition's sound stops being rendered while stopped (silent long enough, or still heard
//! [`AUDITION_RING_CAP_SECS`] after the tail), its last block is faded out and the instrument gets
//! `all_notes_off` and a reset, so no voice is left frozen in it for the next audition to resume
//! ([`LiveNotes::audition_rendered`]). Record-enabled and monitored tracks are watched the same
//! way: whether a device keeps them rendering is not known here.

use super::CtrlKind;
use super::midi::{CHASE_PER_CHANNEL, chase_slot, cleared_by_reset, replays_without_reset};
use soundcraft_dsp::Plugin;
use soundcraft_model::{MidiInput, MidiOutput, Session, Track, TrackId, same_midi_device};
use std::sync::OnceLock;

/// Most input ports one engine tells apart, by an index below `u8::MAX` (which stands for a port
/// with none); later ones still reach tracks that listen to all, except control ports
/// ([`soundcraft_model::is_control_port`]), which the host does not pass on. A port that has a
/// name here is known by it to the tracks that take their input from one device, and to the
/// check that leaves a track's own clip output out of what it plays and records, whichever
/// index it got. Ports from the 64th on share one bit where the engine tells what was lost
/// ([`midi_port_bit`]).
pub const MAX_MIDI_PORTS: usize = 255;

/// A MIDI channel message from a device, for the next block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LiveMidi {
    /// Sample offset within the block.
    pub offset: u32,
    /// Index into [`MidiPorts`]; `u8::MAX` when the port has none.
    pub port: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
    /// The message is what SoundCraft's own clip output just sent to the output port of this
    /// input's device, come straight back (a loop through an IAC bus or a device that echoes).
    /// A track whose MIDI output is that device and channel does not play it: it is its own
    /// playback. Other tracks play it as any input.
    pub echo: bool,
}

impl LiveMidi {
    /// MIDI channel 0..=15.
    pub fn channel(&self) -> u8 {
        self.status & 0x0F
    }
}

/// Names of the input ports, by the index events carry. Slots are written once and read without
/// locking, so the audio thread can look a name up.
#[derive(Debug)]
pub struct MidiPorts {
    names: Vec<OnceLock<String>>,
}

impl Default for MidiPorts {
    fn default() -> Self {
        MidiPorts { names: (0..MAX_MIDI_PORTS).map(|_| OnceLock::new()).collect() }
    }
}

impl MidiPorts {
    /// The index of `name`, giving it a free slot the first time; `u8::MAX` when all are taken.
    /// Not for the audio thread (allocates).
    pub fn assign(&self, name: &str) -> u8 {
        for (i, slot) in self.names.iter().enumerate() {
            if slot.get_or_init(|| name.to_string()) == name {
                return u8::try_from(i).unwrap_or(u8::MAX);
            }
        }
        u8::MAX
    }

    /// The index `name` has, if [`Self::assign`] gave it one.
    pub fn index(&self, name: &str) -> Option<u8> {
        self.names.iter().position(|slot| slot.get().is_some_and(|n| n == name)).and_then(|i| u8::try_from(i).ok())
    }

    pub fn name(&self, port: u8) -> Option<&str> {
        self.names.get(usize::from(port)).and_then(OnceLock::get).map(String::as_str)
    }
}

/// What an [`Audition`] does to the track's instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditionEvent {
    /// Sound `note` (0..=127; higher bits are dropped) at `velocity` (1..=127; 0 counts as 1).
    On { note: u8, velocity: u8 },
    /// Release `note`, if it was auditioned.
    Off { note: u8 },
    /// Release every note auditioned on the track.
    AllOff,
}

/// A note the editor auditions on one track's instrument, for the next block. See "Auditions" in
/// the module text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Audition {
    pub track: TrackId,
    pub event: AuditionEvent,
}

/// How long a stopped engine keeps rendering an instrument after its last audition, so the
/// released note's tail is heard.
pub const AUDITION_TAIL_SECS: f64 = 3.0;

/// How long, after [`AUDITION_TAIL_SECS`], a stopped engine goes on rendering an auditioned
/// instrument that is still heard before it fades it out and resets it.
pub const AUDITION_RING_CAP_SECS: f64 = 30.0;

/// The loudest sample of a block in which an instrument counts as no longer heard (-80 dBFS).
pub const AUDITION_SILENT: f32 = 1e-4;

/// How long an instrument has to stay silent, block after block, before an audition's sound
/// counts as over: a release with gaps in it (a delay, a tremolo) goes on through them.
pub const AUDITION_QUIET_SECS: f64 = 0.25;

/// The session flag that switches Options › MIDI Thru off. Thru is on unless the flag is there,
/// so a session made before the option did anything plays as it did.
pub const NO_MIDI_THRU: &str = "options.no_midi_thru";

/// Whether Options › MIDI Thru is on: live MIDI input plays through the tracks (their instrument
/// and their MIDI output). Recording does not depend on it.
pub fn midi_thru_enabled(s: &Session) -> bool {
    !s.edit.flag(NO_MIDI_THRU)
}

/// Whether a track plays live MIDI input: Options › MIDI Thru is on and the track is active and
/// record-enabled or input-monitored.
pub fn midi_thru(s: &Session, t: &Track) -> bool {
    midi_thru_enabled(s) && !t.inactive && (t.mixer.record_arm || t.mixer.input_monitor)
}

/// Whether an echo of SoundCraft's clip output ([`LiveMidi::echo`]) that arrived from the input
/// port `input` on `channel` is the playback of a track whose MIDI output is `own`: the same
/// device and channel. Such a track neither plays nor records it again; other tracks do.
pub fn own_echo(own: Option<MidiOutput<'_>>, input: Option<&str>, channel: u8) -> bool {
    own.is_some_and(|o| o.channel == channel && input.is_some_and(|i| same_midi_device(i, o.device)))
}

/// Session flag behind Options > Monitor Input on Record-Enabled Tracks. On: a record-enabled audio
/// track hears its input while stopped and while recording, without its input-monitor switch. Off
/// (the default, and every session as it opens: the engine ignores a saved "on"): only the
/// input-monitor switch makes the input heard, so arming a track never feeds the microphone back to
/// the speakers (#42). With it off, an armed track is silent wherever it is recording (inside a punch, or the whole
/// pass with no punch range): never the take it replaces.
pub const MONITOR_ARMED_INPUT: &str = "options.monitor_record_enabled_input";

/// Whether record-enabled audio tracks hear their input without the input-monitor switch.
pub fn monitors_armed_input(s: &soundcraft_model::Session) -> bool {
    s.edit.flag(MONITOR_ARMED_INPUT)
}

/// The bit of `port` in [`crate::MixEngine::midi_lost`]. Ports without an index of their own
/// (`u8::MAX`) share the top bit.
pub fn midi_port_bit(port: u8) -> u64 {
    1u64 << u32::from(port).min(63)
}

/// 128 notes, one bit each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct NoteSet([u64; 2]);

impl NoteSet {
    fn set(&mut self, note: u8, on: bool) {
        let Some(w) = self.0.get_mut(usize::from(note >> 6) & 1) else { return };
        let bit = 1u64 << (note & 63);
        if on {
            *w |= bit;
        } else {
            *w &= !bit;
        }
    }

    fn has(&self, note: u8) -> bool {
        self.0.get(usize::from(note >> 6) & 1).is_some_and(|w| w & (1u64 << (note & 63)) != 0)
    }

    fn is_empty(&self) -> bool {
        self.0 == [0, 0]
    }

    fn union(&self, other: &NoteSet) -> NoteSet {
        let ([a, b], [c, d]) = (self.0, other.0);
        NoteSet([a | c, b | d])
    }

    fn notes(self) -> impl Iterator<Item = u8> {
        (0..128u8).filter(move |n| self.has(*n))
    }
}

/// Owners (input port and channel) a strip keeps apart at a time; see the module text.
pub const MAX_OWNERS: usize = 16;

/// The keys and the pedal of one owner.
#[derive(Debug, Clone, Copy, Default)]
struct Owner {
    used: bool,
    /// Owners without a place of their own are in here too.
    shared: bool,
    port: u8,
    channel: u8,
    /// Every port ([`midi_port_bit`]) and channel (bit `n` for channel `n`) that put something
    /// in this place: one of each, unless the place is shared.
    ports: u64,
    channels: u16,
    /// Keys held down.
    down: NoteSet,
    /// Keys released while the sustain pedal was down.
    sustained: NoteSet,
    pedal: bool,
}

/// The port index a bit of [`midi_port_bit`] stands for.
fn bit_port(bit: u8) -> u8 {
    if bit >= 63 { u8::MAX } else { bit }
}

/// Whether `input` takes every pairing of the ports in `port_bits` ([`midi_port_bit`]) with the
/// channels in `channel_bits` (bit `n` for channel `n`).
fn all_accepted(port_bits: u64, channel_bits: u16, input: &MidiInput<'_>, ports: Option<&MidiPorts>) -> bool {
    (0..64u8).filter(|b| port_bits & (1u64 << b) != 0).all(|b| {
        let name = ports.and_then(|p| p.name(bit_port(b)));
        (0..16u8).filter(|c| channel_bits & (1u16 << c) != 0).all(|c| input.accepts(name, c))
    })
}

impl Owner {
    fn new(port: u8, channel: u8) -> Owner {
        let mut o = Owner { used: true, port, channel, ..Owner::default() };
        o.join(port, channel);
        o
    }

    /// `port` and `channel` keep something in this place.
    fn join(&mut self, port: u8, channel: u8) {
        self.ports |= midi_port_bit(port);
        self.channels |= 1u16 << (channel & 0x0F);
    }

    /// Whether `input` takes every owner that may hold something in this place. A shared place
    /// does not know which of its ports played on which of its channels, so each pairing counts.
    fn accepted(&self, input: &MidiInput<'_>, ports: Option<&MidiPorts>) -> bool {
        if !self.shared {
            // One port and channel: asked by name, whatever its index (the bits of
            // [`midi_port_bit`] stop telling ports apart at the 64th).
            return input.accepts(ports.and_then(|p| p.name(self.port)), self.channel);
        }
        all_accepted(self.ports, self.channels, input, ports)
    }

    fn holds(&self, note: u8) -> bool {
        self.used && (self.down.has(note) || self.sustained.has(note))
    }

    fn is(&self, port: u8, channel: u8) -> bool {
        self.used && self.port == port && self.channel == channel
    }

    /// Whether `port` and `channel` may hold something in this place ([`Self::join`]).
    fn joined(&self, port: u8, channel: u8) -> bool {
        self.used && self.ports & midi_port_bit(port) != 0 && self.channels & (1u16 << (channel & 0x0F)) != 0
    }

    /// Nothing left to remember: the place is free again.
    fn settle(&mut self) {
        if self.down.is_empty() && self.sustained.is_empty() && !self.pedal {
            *self = Owner::default();
        }
    }
}

/// Controller values a strip remembers (one for each owner and controller); see the module text.
pub const MAX_LIVE_CTRLS: usize = 64;

/// The last value an owner gave a controller.
#[derive(Debug, Clone, Copy, Default)]
struct LiveCtrl {
    /// The message as it arrived: its port, and its channel in `status`. `status` 0: free.
    msg: LiveMidi,
    /// When it arrived, among the others ([`LiveNotes::ctrl_order`]).
    order: u64,
    /// The clips set this controller later: the instrument has their value.
    replaced: bool,
}

impl LiveCtrl {
    /// Whether this is the value `e` replaces: the same owner and the same controller (the
    /// controller number counts for control changes only).
    fn is(&self, e: &LiveMidi, data1: u8) -> bool {
        self.msg.status != 0 && self.msg.port == e.port && self.msg.status == e.status && (e.status & 0xF0 != 0xB0 || self.msg.data1 == data1)
    }
}

/// Which controller a message of live input or of the clips sets. `None` for notes and poly pressure.
pub(crate) fn ctrl_kind(status: u8, data1: u8) -> Option<CtrlKind> {
    match status & 0xF0 {
        0xB0 => Some(CtrlKind::Cc(data1)),
        0xC0 => Some(CtrlKind::Program),
        0xD0 => Some(CtrlKind::ChannelPressure),
        0xE0 => Some(CtrlKind::PitchBend),
        _ => None,
    }
}

/// The controllers that Reset All Controllers leaves alone and that have a default in MIDI:
/// `(controller, default, bit in [`LiveNotes::defaults_owed`])`.
const KEPT_BY_RESET: [(u8, u8, u8); 2] = [(7, 100, 1), (10, 64, 2)];

/// The place of `msg` in [`KEPT_BY_RESET`], when it sets one of them.
fn kept_index(msg: &LiveMidi) -> Option<usize> {
    KEPT_BY_RESET.iter().position(|(cc, ..)| msg.status & 0xF0 == 0xB0 && *cc == msg.data1)
}

/// The bit of `msg` in [`LiveNotes::defaults_owed`], when it sets one of [`KEPT_BY_RESET`].
fn kept_by_reset(msg: &LiveMidi) -> u8 {
    if msg.status & 0xF0 != 0xB0 {
        return 0;
    }
    KEPT_BY_RESET.iter().find(|(cc, ..)| *cc == msg.data1).map_or(0, |(.., bit)| *bit)
}

/// The bit of a message in [`LiveNotes::forgotten_patch`]: a program, or one of its banks. 0 for the others.
fn patch_bit(status: u8, data1: u8) -> u8 {
    match ctrl_kind(status, data1) {
        Some(CtrlKind::Program) => 1,
        Some(CtrlKind::Cc(0)) => 2,
        Some(CtrlKind::Cc(32)) => 4,
        _ => 0,
    }
}

/// Clip note-offs a strip can hold back in one block ([`LiveNotes::clip_off_held_back`]); past
/// that a live release in the same block ends the note where the key went up, unless the clips hold
/// the pitch at the block's end.
const MAX_CLIP_OFFS: usize = 16;

/// Clip note-ons and note-offs on the first channel a strip keeps the places of in one block
/// ([`LiveNotes::clip_note`]); past that a live release is weighed against what the clips hold at
/// the end of the block.
const MAX_CLIP_EVENTS: usize = 128;

/// Per-strip state of the live notes, by owner.
#[derive(Debug)]
pub(crate) struct LiveNotes {
    owners: [Owner; MAX_OWNERS],
    /// Controllers, pitch bend, aftertouch or a program change were passed to the instrument.
    controllers: bool,
    /// The last value each owner gave each controller. See "Controllers" in the module text.
    ctrls: [LiveCtrl; MAX_LIVE_CTRLS],
    /// Counts the controller messages kept, to tell their order.
    ctrl_order: u64,
    /// Where in this block the clips last set each controller ([`chase_slot`]) on the channel live input plays: the
    /// sample offset plus one, 0 when they did not.
    clip_ctrls: [usize; CHASE_PER_CHANNEL],
    /// The ports ([`midi_port_bit`]) and channels (bit `n` for channel `n`) of the values the
    /// full table forgot: the instrument may still have a value of theirs.
    forgotten_ports: u64,
    forgotten_channels: u16,
    /// Which of the program and the banks ([`patch_bit`]) that the full table forgot are still live input's: the clips
    /// have not replaced them since.
    forgotten_patch: u8,
    /// For each of [`KEPT_BY_RESET`], the port and channel that set it last: that is the value
    /// the instrument has. The default is owed when that source goes, not when another does
    /// (one that set it earlier, or one whose value the full table forgot).
    kept_last: [Option<(u8, u8)>; 2],
    /// Note-offs of the clips that were held back in this block because a live key held the
    /// pitch: `(pitch, sample offset, where the last live owner let go of the pitch in this
    /// block)`, the last `usize::MAX` while it has not. What becomes of them is settled once the
    /// block's live events are all played ([`Self::settle_clip_offs`]).
    clip_offs: [(u8, usize, usize); MAX_CLIP_OFFS],
    clip_offs_len: usize,
    /// Where in this block the clips strike and end pitches on the first channel: `(pitch, sample
    /// offset, whether it sounds from there)`, in the order they were sent.
    clip_events: [(u8, usize, bool); MAX_CLIP_EVENTS],
    /// How many there were. More than the table takes means it does not tell the whole block (also
    /// set when a note-off could not be held back).
    clip_events_len: usize,
    /// Pitches the clips hold at the start of this block, before [`Self::clip_events`].
    clip_start: NoteSet,
    /// Which of [`KEPT_BY_RESET`] a live source that is gone had set: the next reset of the
    /// instrument's controllers does not undo that ([`Self::restore_defaults`]).
    defaults_owed: u8,
    /// Pitches the track's clips hold on the instrument's first channel, the one live input plays:
    /// as of the end of the last block that was scheduled ([`Self::set_clip_notes`]).
    clip: NoteSet,
    /// Pitches the editor auditions on this track ([`Self::audition`]).
    audition: NoteSet,
    /// Frames the instrument still renders while stopped after the last audition.
    audition_tail: usize,
    /// The tail is over but the instrument was still heard in the last block it rendered: it
    /// goes on rendering until it is silent ([`Self::audition_rendered`]).
    audition_ringing: bool,
    /// Frames rendered while ringing, against [`AUDITION_RING_CAP_SECS`].
    audition_rung: usize,
    /// Frames rendered silent in a row while ringing, against [`AUDITION_QUIET_SECS`].
    audition_quiet: usize,
    /// The loudest sample of the last block after the instrument: out of the track's inserts and
    /// at the main output ([`Self::hear`]).
    audition_heard: f32,
}

impl Default for LiveNotes {
    fn default() -> Self {
        LiveNotes {
            owners: [Owner::default(); MAX_OWNERS],
            controllers: false,
            ctrls: [LiveCtrl::default(); MAX_LIVE_CTRLS],
            ctrl_order: 0,
            clip_ctrls: [0; CHASE_PER_CHANNEL],
            forgotten_ports: 0,
            forgotten_channels: 0,
            forgotten_patch: 0,
            kept_last: [None; 2],
            clip_offs: [(0, 0, usize::MAX); MAX_CLIP_OFFS],
            clip_offs_len: 0,
            clip_events: [(0, 0, false); MAX_CLIP_EVENTS],
            clip_events_len: 0,
            clip_start: NoteSet::default(),
            defaults_owed: 0,
            clip: NoteSet::default(),
            audition: NoteSet::default(),
            audition_tail: 0,
            audition_ringing: false,
            audition_rung: 0,
            audition_quiet: 0,
            audition_heard: 0.0,
        }
    }
}

impl LiveNotes {
    /// Forget everything (the instrument was told `all_notes_off`).
    pub(crate) fn clear(&mut self) {
        // What live input did to the volume and the pan is still on the instrument.
        let owed = self.kept_set();
        *self = LiveNotes::default();
        self.defaults_owed = owed;
    }

    /// Which of [`KEPT_BY_RESET`] live input has set on the instrument, as far as is known.
    fn kept_set(&self) -> u8 {
        let last = KEPT_BY_RESET.iter().zip(&self.kept_last).filter(|(_, last)| last.is_some()).fold(0, |m, ((.., bit), _)| m | bit);
        self.ctrls.iter().filter(|c| c.msg.status != 0).fold(self.defaults_owed | last, |m, c| m | kept_by_reset(&c.msg))
    }

    /// The sources picked by `gone` (a port and a channel) went away: where one of them had set
    /// the volume or the pan last, the default of that controller is owed. True when there was
    /// one, so that the caller resets the controllers.
    fn kept_last_gone(&mut self, gone: impl Fn(u8, u8) -> bool) -> bool {
        let mut any = false;
        for ((.., bit), last) in KEPT_BY_RESET.iter().zip(self.kept_last.iter_mut()) {
            if last.is_some_and(|(port, channel)| gone(port, channel)) {
                self.defaults_owed |= bit;
                *last = None;
                any = true;
            }
        }
        any
    }

    /// A new block starts: no clip note-off is held back yet, and none of the clips' note-ons and
    /// note-offs are known.
    pub(crate) fn begin_block(&mut self) {
        self.clip_offs_len = 0;
        self.clip_events_len = 0;
        self.clip_ctrls.fill(0);
    }

    /// The clips sent the controller `message` at sample `offset` of this block, on the channel live input plays, or a
    /// moved offset skipped it. It replaces what live input gave that controller before.
    pub(crate) fn clip_controller(&mut self, message: [u8; 3], offset: usize) {
        let [status, data1, _] = message;
        let Some(slot) = ctrl_kind(status, data1).and_then(chase_slot) else { return };
        // Reset All Controllers sets every controller it clears.
        let sets = |other: usize| other == slot || slot == 121 && cleared_by_reset(other);
        for (_, at) in self.clip_ctrls.iter_mut().enumerate().filter(|(other, _)| sets(*other)) {
            *at = (*at).max(offset.saturating_add(1));
        }
        for c in self.ctrls.iter_mut().filter(|c| c.msg.status != 0) {
            c.replaced |= ctrl_kind(c.msg.status, c.msg.data1).and_then(chase_slot).is_some_and(sets);
        }
        self.forgotten_patch &= !patch_bit(status, data1);
    }

    /// The clips' note-off for `pitch` at sample `offset` of this block was not sent, as a live
    /// key holds the pitch.
    pub(crate) fn clip_off_held_back(&mut self, pitch: u8, offset: usize) {
        if let Some(slot) = self.clip_offs.get_mut(self.clip_offs_len) {
            *slot = (pitch, offset, usize::MAX);
            self.clip_offs_len += 1;
            self.clip_note(pitch, offset, false);
        } else {
            // This note-off is not sent later, so a release must not wait for it: the clips count
            // as they end the block.
            self.clip_events_len = MAX_CLIP_EVENTS.saturating_add(1);
        }
    }

    /// The pitches the clips hold on the first channel where this block starts, before the note-ons
    /// and note-offs it has of them ([`Self::clip_note`]).
    pub(crate) fn set_clip_start(&mut self, held: impl IntoIterator<Item = u8>) {
        self.clip_start = NoteSet::default();
        for note in held {
            self.clip_start.set(note & 0x7F, true);
        }
    }

    /// A clip strikes (`sounding`) or ends `pitch` on the first channel at sample `offset` of this
    /// block.
    pub(crate) fn clip_note(&mut self, pitch: u8, offset: usize, sounding: bool) {
        if let Some(slot) = self.clip_events.get_mut(self.clip_events_len) {
            *slot = (pitch, offset, sounding);
        }
        self.clip_events_len = self.clip_events_len.saturating_add(1);
    }

    /// Whether the clips hold `note` at sample `at` of the block: as its last note-on or note-off up
    /// to there leaves it (on one sample, the one sent last).
    fn clip_holds_at(&self, note: u8, at: usize) -> bool {
        let Some(events) = self.clip_events.get(..self.clip_events_len) else { return self.clip.has(note) };
        let mut of_note = events.iter().filter(|(pitch, ..)| *pitch == note).peekable();
        if of_note.peek().is_none() {
            return self.clip.has(note);
        }
        let last = of_note.filter(|(_, offset, _)| *offset <= at).max_by_key(|(_, offset, _)| *offset);
        last.map_or(self.clip_start.has(note), |&(.., sounding)| sounding)
    }

    /// Whether a live release of `note` at sample `at` still needs its own note-off, where note-offs
    /// of the clips were held back in this block: the clips don't hold the pitch there, and none of
    /// those note-offs comes later (`ended_later`), or it ends a note the clips strike only after `at`.
    fn release_is_due(&self, note: u8, at: usize, ended_later: bool) -> bool {
        let struck_later = || {
            let events = self.clip_events.get(..self.clip_events_len).unwrap_or_default();
            events.iter().any(|&(pitch, offset, sounding)| pitch == note && sounding && offset > at)
        };
        !self.clip_holds_at(note, at) && (!ended_later || struck_later())
    }

    /// The last live owner let go of `note` at sample `at`: the note ends, unless a clip holds it
    /// there. When note-offs of the clips for it were held back in this block, where it ends
    /// is settled after the block's live events ([`Self::settle_clip_offs`]): the key may go
    /// down again before the clip's note would have ended.
    fn end_note(&mut self, inst: &mut dyn Plugin, at: usize, note: u8) {
        if self.holds(note) {
            return;
        }
        let mut held_back = false;
        for entry in self.clip_offs.iter_mut().take(self.clip_offs_len).filter(|(pitch, ..)| *pitch == note) {
            entry.2 = at;
            held_back = true;
        }
        if !held_back && !self.clip_holds_at(note, at) {
            inst.note_off(at, note);
        }
    }

    /// A live key takes `note` at sample `at`. If no live owner held it since one let go
    /// earlier in the block, what happened in between is settled now: the clips' held back
    /// note-offs of that stretch are sent where they were (the clip's note ended there, and the
    /// instrument gets to release it before the new press), and when the clips held nothing there
    /// ([`Self::release_is_due`]), the note ends where the key went up. Held back note-offs that
    /// come later stay held back: the key is down again.
    fn press_settles_clip_offs(&mut self, inst: &mut dyn Plugin, at: usize, note: u8) {
        let n = self.clip_offs_len;
        let Some(released) = self.clip_offs.iter().take(n).filter(|(pitch, ..)| *pitch == note).map(|(.., r)| *r).filter(|r| *r != usize::MAX).max()
        else {
            return;
        };
        let (mut sent, mut later) = (false, false);
        let offs = self.clip_offs;
        for (i, &(_, off, _)) in offs.iter().take(n).enumerate().filter(|(_, (pitch, ..))| *pitch == note) {
            let due = off >= released && off < at;
            // The clips may strike the pitch again on that sample.
            if due && !self.clip_holds_at(note, off) {
                inst.note_off(off, note);
            }
            let Some(entry) = self.clip_offs.get_mut(i) else { continue };
            if due {
                // Done with: no pitch has this number.
                entry.0 = u8::MAX;
                sent = true;
            } else {
                later |= off >= at;
                entry.2 = usize::MAX;
            }
        }
        if self.release_is_due(note, released, sent || later) {
            inst.note_off(released, note);
        }
    }

    /// The block's live events are played: send the note-offs that go with the clips' held back
    /// ones. A pitch a live key holds again gets none (that owner ends it). For a pitch no live
    /// owner holds, the clips' note-offs from where the last key went up are sent where they were,
    /// unless the clips hold the pitch there: the clip's note lasts as long as the clip says, and a
    /// gap between two clip notes stays. When they were all earlier than that, or the clips strike
    /// the pitch only after the key went up, the note ends where the key went up
    /// ([`Self::release_is_due`]).
    pub(crate) fn settle_clip_offs(&mut self, inst: &mut dyn Plugin) {
        let offs = self.clip_offs;
        let n = std::mem::take(&mut self.clip_offs_len);
        for (i, &(note, _, released)) in offs.iter().take(n).enumerate() {
            // Each pitch once, at its first entry; not one no live owner let go of.
            let first = offs.iter().take(i).all(|(pitch, ..)| *pitch != note);
            if !first || note == u8::MAX || released == usize::MAX || self.holds(note) {
                continue;
            }
            // The last time a live owner let go of it in this block.
            let released =
                offs.iter().take(n).filter(|(pitch, ..)| *pitch == note).map(|(.., at)| *at).filter(|at| *at != usize::MAX).max().unwrap_or(released);
            let mut any = false;
            for &(_, off, _) in offs.iter().take(n).filter(|(pitch, off, _)| *pitch == note && *off >= released) {
                if !self.clip_holds_at(note, off) {
                    inst.note_off(off, note);
                }
                any = true;
            }
            if self.release_is_due(note, released, any) {
                inst.note_off(released, note);
            }
        }
    }

    /// After the controllers of the instrument's first channel, where live input plays, were reset,
    /// and before the clips' values are sent (`from_clips`: the controllers the clips give a value
    /// on that channel, bit `n` for CC `n`): the volume and the pan that a live source which is
    /// gone had set go back to MIDI's defaults, unless the clips or a live source that is still
    /// there say otherwise. The clips' values follow, so a receiver that shares them across
    /// channels ends on the clips' value. See "Controllers" in the module text.
    pub(crate) fn restore_defaults(&mut self, from_clips: u128, inst: &mut dyn Plugin) {
        let owed = std::mem::take(&mut self.defaults_owed);
        let live = self.ctrls.iter().filter(|c| c.msg.status != 0).fold(0, |m, c| m | kept_by_reset(&c.msg));
        for (cc, default, bit) in KEPT_BY_RESET {
            if owed & bit != 0 && live & bit == 0 && from_clips & (1u128 << cc) == 0 {
                inst.midi(0, [0xB0, cc, default]);
            }
        }
        // Where the source that set the volume or the pan last is gone and another one's value
        // is sent again ([`Self::resend_controllers`]), that one is the last setter from now on:
        // when it goes too, the default is owed.
        for ((cc, ..), last) in KEPT_BY_RESET.iter().zip(self.kept_last.iter_mut()).filter(|(_, last)| last.is_none()) {
            let newest = self.ctrls.iter().filter(|c| c.msg.status & 0xF0 == 0xB0 && c.msg.data1 == *cc).max_by_key(|c| c.order);
            *last = newest.map(|c| (c.msg.port, c.msg.channel()));
        }
    }

    /// Whether a live note may still sound, or a pedal is down.
    pub(crate) fn active(&self) -> bool {
        self.owners.iter().any(|o| o.used)
    }

    /// Whether live input left anything on the instrument: notes, a pedal, or controllers.
    pub(crate) fn touched(&self) -> bool {
        self.controllers || self.active()
    }

    /// Whether a live owner holds `note` (a key down or the pedal). The clips ask before they end
    /// a note of the same pitch: live input shares the instrument's first channel, where a release
    /// is by pitch, so that note-off would silence the key that is still down.
    pub(crate) fn holds(&self, note: u8) -> bool {
        self.audition.has(note) || self.owners.iter().any(|o| o.holds(note))
    }

    /// Play the editor's auditions of this track (`events`, in order), at the start of the block.
    /// `lost`: some auditions never reached the engine, and one of them may have been a release,
    /// so after `events` every auditioned note is released. `tail` is how many frames the
    /// instrument goes on rendering while stopped after the last audition ([`Self::auditioning`]).
    pub(crate) fn audition(&mut self, inst: &mut dyn Plugin, events: impl Iterator<Item = AuditionEvent>, lost: bool, frames: usize, tail: usize) {
        let mut any = false;
        for e in events {
            any = true;
            match e {
                AuditionEvent::On { note, velocity } => {
                    let (note, velocity) = (note & 0x7F, (velocity & 0x7F).max(1));
                    self.audition.set(note, true);
                    self.press_settles_clip_offs(inst, 0, note);
                    inst.note_on(0, note, velocity);
                }
                AuditionEvent::Off { note } => {
                    let note = note & 0x7F;
                    if self.audition.has(note) {
                        self.audition.set(note, false);
                        self.end_note(inst, 0, note);
                    }
                }
                AuditionEvent::AllOff => self.audition_all_off(inst),
            }
        }
        if lost && !self.audition.is_empty() {
            self.audition_all_off(inst);
            any = true;
        }
        self.settle_clip_offs(inst);
        if any || !self.audition.is_empty() {
            self.audition_tail = tail;
            self.end_ringing();
        } else if self.audition_tail > 0 {
            self.audition_tail = self.audition_tail.saturating_sub(frames);
            // The tail ends in this block: whether it still rings is told once it is rendered.
            self.audition_ringing = self.audition_tail == 0;
        }
    }

    fn end_ringing(&mut self) {
        self.audition_ringing = false;
        self.audition_rung = 0;
        self.audition_quiet = 0;
    }

    /// Whether a live key or the sustain pedal holds a note on the instrument.
    fn live_held(&self) -> bool {
        self.owners.iter().any(|o| o.used && !(o.down.is_empty() && o.sustained.is_empty()))
    }

    /// A block of an auditioned track came out of its inserts, or the main mix (with the auxes it
    /// sends to) out of the masters, `peak` its loudest sample. The next block's
    /// [`Self::audition_rendered`] counts it, as the instrument is rendered before them.
    pub(crate) fn hear(&mut self, peak: f32) {
        self.audition_heard = self.audition_heard.max(peak);
    }

    /// The instrument rendered a block after an audition's tail, `peak` its loudest sample; what
    /// was heard after it in the block before ([`Self::hear`]) counts too.
    /// While the transport plays (`playing`, which renders every block) or a live key holds a
    /// note, the watch waits: playback that reaches its end stops without a reset, so the watch
    /// has to go on after it. Otherwise it ends after `quiet` silent frames in a row, or `cap`
    /// frames in all. True when it ends: the caller fades this block out, then sends
    /// `all_notes_off` and resets the instrument, so nothing of the audition is left to sound
    /// again later.
    pub(crate) fn audition_rendered(&mut self, playing: bool, peak: f32, frames: usize, (quiet, cap): (usize, usize)) -> bool {
        let peak = peak.max(std::mem::take(&mut self.audition_heard));
        if !self.audition_ringing {
            return false;
        }
        if playing || self.live_held() {
            self.audition_rung = 0;
            self.audition_quiet = 0;
            return false;
        }
        self.audition_rung = self.audition_rung.saturating_add(frames);
        self.audition_quiet = if peak <= AUDITION_SILENT { self.audition_quiet.saturating_add(frames) } else { 0 };
        if self.audition_quiet >= quiet || self.audition_rung >= cap {
            self.end_ringing();
            return true;
        }
        false
    }

    /// The track renders nothing (inactive, removed, or without a working instrument), so its
    /// auditions can neither sound nor be released in a block: forget them, and release their
    /// notes on `inst` when there is one, so it holds none when it plays again. True when `inst`
    /// was reset, which cleared its controllers too: they are to be set again when it next plays.
    pub(crate) fn drop_auditions(&mut self, inst: Option<&mut dyn Plugin>) -> bool {
        let freed = std::mem::take(&mut self.audition);
        let rang = self.audition_tail > 0 || self.audition_ringing;
        self.audition_tail = 0;
        self.end_ringing();
        if let Some(inst) = inst {
            for note in freed.notes().filter(|n| !self.sounding(*n)) {
                inst.note_off(0, note);
            }
            // It stops rendering here: a release still ringing would be frozen in it.
            if rang || !freed.is_empty() {
                inst.all_notes_off();
                inst.reset();
                return true;
            }
        }
        false
    }

    /// Release every auditioned note; a pitch a device or a clip still holds keeps sounding.
    fn audition_all_off(&mut self, inst: &mut dyn Plugin) {
        let freed = std::mem::take(&mut self.audition);
        for note in freed.notes() {
            self.end_note(inst, 0, note);
        }
    }

    /// Release every auditioned note, and leave its tail to the transport's, which rings out too: the
    /// instrument goes on with what else sounds on it.
    pub(crate) fn release_auditions(&mut self, inst: &mut dyn Plugin) {
        self.audition_all_off(inst);
        self.audition_tail = 0;
        self.end_ringing();
    }

    /// Whether an auditioned note is held, or one was released so recently that its tail may
    /// still ring: a stopped engine keeps rendering the instrument meanwhile.
    pub(crate) fn auditioning(&self) -> bool {
        !self.audition.is_empty() || self.audition_tail > 0 || self.audition_ringing
    }

    /// The pitches the track's clips hold on the instrument's first channel (the one live input
    /// plays), told before each block's live events: as of the block's end once its clip notes are
    /// scheduled. A live release of a pitch a clip holds where the key goes up
    /// ([`Self::clip_holds_at`]) is not sent on: the clip's note goes on sounding and ends with its
    /// own note-off.
    pub(crate) fn set_clip_notes(&mut self, held: impl IntoIterator<Item = u8>) {
        self.clip = NoteSet::default();
        for note in held {
            self.clip.set(note & 0x7F, true);
        }
    }

    /// Whether anything still holds `note` on the instrument: a live owner or a clip.
    fn sounding(&self, note: u8) -> bool {
        self.clip.has(note) || self.holds(note)
    }

    /// The track's input changed: owners it no longer takes would never be heard releasing, so
    /// what they hold ends now. Owners it still takes stay. The shared place goes when the input
    /// no longer takes any one of the owners in it. True when a controller one of them set was
    /// forgotten ([`Self::forget_controllers`]).
    fn drop_unaccepted(&mut self, input: &MidiInput<'_>, ports: Option<&MidiPorts>, inst: &mut dyn Plugin) -> bool {
        if self.active() {
            self.drop_owners(inst, 0, |o| !o.accepted(input, ports));
        }
        // A source whose value the full table forgot may be among those the input dropped.
        let forgotten = self.forgotten_ports != 0 && !all_accepted(self.forgotten_ports, self.forgotten_channels, input, ports);
        let forgotten = self.kept_last_gone(|port, channel| !input.accepts(ports.and_then(|p| p.name(port)), channel)) || forgotten;
        self.forget_controllers(|c| !input.accepts(ports.and_then(|p| p.name(c.port)), c.channel())) || forgotten
    }

    /// Forget the controllers last set by the sources picked by `gone`. True when there were
    /// any: the instrument still has their values, and the caller sets its controllers again
    /// (from the clips, then [`Self::resend_controllers`]).
    fn forget_controllers(&mut self, gone: impl Fn(&LiveMidi) -> bool) -> bool {
        let mut any = false;
        for c in self.ctrls.iter_mut().filter(|c| c.msg.status != 0 && gone(&c.msg)) {
            *c = LiveCtrl::default();
            any = true;
        }
        any
    }

    /// Keep `e` (a controller, bend, channel pressure or program message with masked data
    /// `d1`, `d2`), played at sample `at` of the block, as the last value its owner gave that
    /// controller. When the table is full the oldest value goes.
    fn keep_controller(&mut self, e: &LiveMidi, at: usize, d1: u8, d2: u8) {
        // The clips' controllers of this block were sent already: one of them may come after this.
        let slot = ctrl_kind(e.status, d1).and_then(chase_slot);
        let replaced = slot.and_then(|slot| self.clip_ctrls.get(slot)).is_some_and(|clips| *clips > at.saturating_add(1));
        if let Some(last) = kept_index(&LiveMidi { data1: d1, ..*e }).and_then(|i| self.kept_last.get_mut(i)) {
            *last = Some((e.port, e.channel()));
        }
        self.ctrl_order = self.ctrl_order.saturating_add(1);
        let order = self.ctrl_order;
        let free = self.ctrls.iter().position(|c| c.is(e, d1)).or_else(|| self.ctrls.iter().position(|c| c.msg.status == 0));
        let at = free.or_else(|| {
            // Full: the oldest value goes. Its source is remembered, so that the controllers are
            // still set again when that source goes away.
            let (i, oldest) = self.ctrls.iter().enumerate().min_by_key(|(_, c)| c.order)?;
            self.forgotten_ports |= midi_port_bit(oldest.msg.port);
            self.forgotten_channels |= 1u16 << oldest.msg.channel();
            if !oldest.replaced {
                self.forgotten_patch |= patch_bit(oldest.msg.status, oldest.msg.data1);
            }
            Some(i)
        });
        if let Some(c) = at.and_then(|i| self.ctrls.get_mut(i)) {
            *c = LiveCtrl { msg: LiveMidi { offset: 0, data1: d1, data2: d2, ..*e }, order, replaced };
        }
    }

    /// Whether live input gave the controller of this [`chase_slot`] a value.
    pub(crate) fn has_set(&self, slot: usize) -> bool {
        self.ctrls.iter().any(|c| c.msg.status != 0 && ctrl_kind(c.msg.status, c.msg.data1).and_then(chase_slot) == Some(slot))
    }

    /// Whether live input set a program or a bank that the clips have not replaced since.
    pub(crate) fn has_patch_on_top(&self) -> bool {
        self.forgotten_patch != 0 || self.ctrls.iter().any(|c| !c.replaced && patch_bit(c.msg.status, c.msg.data1) != 0)
    }

    /// Send the instrument the controller values of the live sources that are left, after its
    /// controllers were reset to what the clips say: in the order they arrived, so that a
    /// controller several sources set ends at the newest of their values. They are on top again, until the clips set that
    /// controller once more.
    pub(crate) fn resend_controllers(&mut self, inst: &mut dyn Plugin) {
        self.resend(inst, |_| true);
        self.ctrls.iter_mut().for_each(|c| c.replaced = false);
        // A forgotten one is not sent: the instrument is on what the clips say.
        self.forgotten_patch = 0;
    }

    /// The same after the clips' controllers were sent again at a moved offset, without a reset. The values that the
    /// clips replaced since stay replaced, and nothing that changes a patch is sent again.
    pub(crate) fn resend_after_move(&self, inst: &mut dyn Plugin) {
        self.resend(inst, |c| !c.replaced && ctrl_kind(c.msg.status, c.msg.data1).is_some_and(replays_without_reset));
    }

    fn resend(&self, inst: &mut dyn Plugin, which: impl Fn(&LiveCtrl) -> bool) {
        let mut after = 0u64;
        // The table is small: take the next oldest each time instead of sorting a copy.
        while let Some(c) = self.ctrls.iter().filter(|c| c.msg.status != 0 && c.order > after && which(c)).min_by_key(|c| c.order) {
            inst.midi(0, [c.msg.status & 0xF0, c.msg.data1, c.msg.data2]);
            after = c.order;
        }
    }

    /// Before the block's events are played: let go of what the ports in `lost` hold
    /// ([`Self::release_ports`]) and of the owners `t` no longer listens to. True when the
    /// instrument's controllers have to be set again, as one of those sources had set some.
    pub(crate) fn reconcile(&mut self, t: &Track, lost: u64, ports: Option<&MidiPorts>, inst: &mut dyn Plugin) -> bool {
        let lost = self.release_ports(lost, inst);
        let stale = self.drop_unaccepted(&MidiInput::of(&t.mixer.input), ports, inst) || lost;
        if stale {
            // The caller resets the instrument's controllers: no forgotten value is left on it,
            // but for the volume and the pan, which the reset does not touch (`kept_last` goes
            // on saying whose they are).
            self.forgotten_ports = 0;
            self.forgotten_channels = 0;
        }
        stale
    }

    fn shared_place(&self) -> Option<usize> {
        self.owners.iter().position(|o| o.used && o.shared)
    }

    /// The place of an owner: its own, else the shared one when the owner joined it. A source
    /// that put nothing there has nothing to release there: its note-off for a pitch another
    /// owner holds in the shared place must not end that note.
    fn find(&self, port: u8, channel: u8) -> Option<usize> {
        self.owners
            .iter()
            .position(|o| o.is(port, channel))
            .or_else(|| self.shared_place().filter(|i| self.owners.get(*i).is_some_and(|o| o.joined(port, channel))))
    }

    /// The place of an owner that has something to hold: its own; else the shared one while it
    /// is in use (the owner may hold keys there already, and must not get a second place); else
    /// a free one, or the last one, shared from then on.
    fn place(&mut self, port: u8, channel: u8) -> Option<usize> {
        if let Some(i) = self.owners.iter().position(|o| o.is(port, channel)) {
            return Some(i);
        }
        let i = match self.shared_place() {
            Some(i) => i,
            None => {
                if let Some(i) = self.owners.iter().position(|o| !o.used) {
                    *self.owners.get_mut(i)? = Owner::new(port, channel);
                    return Some(i);
                }
                self.owners.len().checked_sub(1)?
            }
        };
        let o = self.owners.get_mut(i)?;
        o.shared = true;
        o.join(port, channel);
        Some(i)
    }

    /// Let go of everything the owners picked by `which` hold; a pitch another owner still holds
    /// keeps sounding.
    fn drop_owners(&mut self, inst: &mut dyn Plugin, at: usize, which: impl Fn(&Owner) -> bool) {
        let mut freed = NoteSet::default();
        for o in self.owners.iter_mut().filter(|o| o.used && which(o)) {
            freed = freed.union(&o.down).union(&o.sustained);
            *o = Owner::default();
        }
        for note in freed.notes() {
            self.end_note(inst, at, note);
        }
    }

    /// Release what live input started, leaving notes from clips alone. True when live input
    /// also moved the instrument's controllers: the caller chases them back to the clips' values.
    pub(crate) fn release(&mut self, inst: &mut dyn Plugin) -> bool {
        self.drop_owners(inst, 0, |_| true);
        self.settle_clip_offs(inst);
        self.defaults_owed = self.kept_set();
        self.ctrls = [LiveCtrl::default(); MAX_LIVE_CTRLS];
        self.forgotten_ports = 0;
        self.forgotten_channels = 0;
        self.forgotten_patch = 0;
        self.kept_last = [None; 2];
        std::mem::take(&mut self.controllers)
    }

    /// Events of the ports in `lost` ([`midi_port_bit`]) were dropped: release what those ports
    /// hold. The shared place goes too when one of them joined it, as it may hold their notes
    /// (it does not know whose are whose); the loss of a port that is not in it leaves the notes
    /// of the others there alone. True when a controller one of those ports set was forgotten
    /// ([`Self::forget_controllers`]).
    pub(crate) fn release_ports(&mut self, lost: u64, inst: &mut dyn Plugin) -> bool {
        if lost == 0 {
            return false;
        }
        if self.active() {
            self.drop_owners(inst, 0, |o| lost & o.ports != 0);
        }
        // The port may have set a controller whose value the full table forgot.
        let forgotten = lost & self.forgotten_ports != 0;
        let forgotten = self.kept_last_gone(|port, _| lost & midi_port_bit(port) != 0) || forgotten;
        self.forget_controllers(|c| lost & midi_port_bit(c.port) != 0) || forgotten
    }

    /// Play the block's events that `t` listens to, after [`Self::reconcile`]. `own` is the
    /// track's MIDI output: an echo of the clip output ([`LiveMidi::echo`]) that came back from
    /// that device on that channel is the track's own playback and is not played again, except
    /// a Note-Off or pedal up that ends what an owner holds.
    pub(crate) fn play(
        &mut self,
        t: &Track,
        own: Option<MidiOutput<'_>>,
        inst: &mut dyn Plugin,
        events: &[LiveMidi],
        ports: Option<&MidiPorts>,
        frames: usize,
    ) {
        let input = MidiInput::of(&t.mixer.input);
        for e in events {
            let channel = e.channel();
            let name = ports.and_then(|p| p.name(e.port));
            // The track's own playback is not played again. A release still reaches the owner:
            // the note or pedal it ends may be held from before the output moved to this device
            // and channel, and only takes effect where an owner holds it.
            let release = matches!((e.status & 0xF0, e.data1 & 0x7F, e.data2 & 0x7F), (0x80, _, _) | (0x90, _, 0) | (0xB0, 64, 0..=63));
            if !input.accepts(name, channel) || (e.echo && !release && own_echo(own, name, channel)) {
                continue;
            }
            let at = usize::try_from(e.offset).unwrap_or(0).min(frames.saturating_sub(1));
            let (d1, d2) = (e.data1 & 0x7F, e.data2 & 0x7F);
            match e.status & 0xF0 {
                0x90 if d2 > 0 => {
                    let Some(o) = self.place(e.port, channel).and_then(|i| self.owners.get_mut(i)) else { continue };
                    o.down.set(d1, true);
                    o.sustained.set(d1, false);
                    self.press_settles_clip_offs(inst, at, d1);
                    inst.note_on(at, d1, d2);
                }
                0x80 | 0x90 => {
                    let Some(o) = self.find(e.port, channel).and_then(|i| self.owners.get_mut(i)) else { continue };
                    if !o.down.has(d1) {
                        continue;
                    }
                    o.down.set(d1, false);
                    if o.pedal {
                        o.sustained.set(d1, true);
                        continue;
                    }
                    o.settle();
                    self.end_note(inst, at, d1);
                }
                // Sustain pedal down: the owner needs a place to keep it.
                0xB0 if d1 == 64 && d2 >= 64 => {
                    if let Some(o) = self.place(e.port, channel).and_then(|i| self.owners.get_mut(i)) {
                        o.pedal = true;
                    }
                }
                // Sustain pedal up: the notes it held end, unless another owner holds them.
                0xB0 if d1 == 64 => {
                    let Some(o) = self.find(e.port, channel).and_then(|i| self.owners.get_mut(i)) else { continue };
                    let freed = std::mem::take(&mut o.sustained);
                    o.pedal = false;
                    o.settle();
                    for note in freed.notes() {
                        self.end_note(inst, at, note);
                    }
                }
                // All Sound Off, All Notes Off: channel messages, so for this owner.
                0xB0 if d1 == 120 || d1 == 123 => {
                    if let Some(i) = self.find(e.port, channel) {
                        let shared = self.owners.get(i).is_some_and(|o| o.shared);
                        self.drop_owners(inst, at, |o| if shared { o.shared } else { o.is(e.port, channel) });
                    }
                }
                // Other controllers, aftertouch, program change and pitch bend: passed on.
                // Channel mode messages (120 and up) are not; the two that matter are above.
                status @ (0xA0 | 0xB0 | 0xC0 | 0xD0 | 0xE0) if status != 0xB0 || d1 < 120 => {
                    // Program change and channel pressure have one data byte.
                    let d2 = if matches!(status, 0xC0 | 0xD0) { 0 } else { d2 };
                    inst.midi(at, [status, d1, d2]);
                    self.controllers = true;
                    // Poly aftertouch belongs to a key and is not kept.
                    if status != 0xA0 {
                        self.keep_controller(e, at, d1, d2);
                    }
                }
                _ => {}
            }
        }
        self.settle_clip_offs(inst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_dsp::PluginInfo;

    /// An instrument that writes down the notes it is sent, `(on, pitch)`, and the other messages.
    #[derive(Default)]
    struct Log(Vec<(bool, u8)>, Vec<[u8; 3]>, Vec<usize>);

    impl Plugin for Log {
        fn info(&self) -> &'static PluginInfo {
            soundcraft_dsp::create("gain").unwrap().info()
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, _: &str, _: f32) -> bool {
            false
        }
        fn param(&self, _: &str) -> Option<f32> {
            None
        }
        fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
        fn note_on(&mut self, _: usize, note: u8, _: u8) {
            self.0.push((true, note));
        }
        fn note_off(&mut self, at: usize, note: u8) {
            self.0.push((false, note));
            self.2.push(at);
        }
        fn midi(&mut self, _: usize, msg: [u8; 3]) {
            self.1.push(msg);
        }
    }

    fn ev(port: u8, status: u8, data1: u8, data2: u8) -> LiveMidi {
        LiveMidi { offset: 0, port, status, data1, data2, echo: false }
    }

    /// Plays `events` on a track that listens to everything and returns what the instrument got.
    fn play(live: &mut LiveNotes, events: &[LiveMidi]) -> Vec<(bool, u8)> {
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let mut log = Log::default();
        live.play(s.track(id).unwrap(), None, &mut log, events, None, 512);
        log.0
    }

    #[test]
    fn an_echo_of_the_clip_output_is_not_played_again_on_the_track_that_sent_it() {
        let ports = MidiPorts::default();
        let syn = ports.assign("SYN");
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let t = s.track(id).unwrap();
        let echo = |status| LiveMidi { echo: true, ..ev(syn, status, 60, 100) };
        let heard = |own: Option<MidiOutput<'_>>, events: &[LiveMidi]| {
            let mut log = Log::default();
            LiveNotes::default().play(t, own, &mut log, events, Some(&ports), 512);
            log.0
        };
        let own = MidiOutput { device: "SYN", channel: 2 };
        assert!(heard(Some(own), &[echo(0x92)]).is_empty(), "its own playback, back from SYN on its channel");
        assert_eq!(heard(Some(own), &[echo(0x93)]), [(true, 60)], "another channel is another track's");
        assert_eq!(heard(Some(MidiOutput { device: "Synth", channel: 2 }), &[echo(0x92)]), [(true, 60)], "another device's output");
        assert_eq!(heard(None, &[echo(0x92)]), [(true, 60)]);
        assert_eq!(heard(Some(own), &[ev(syn, 0x92, 60, 100)]), [(true, 60)], "input that is no echo plays");
    }

    #[test]
    fn a_port_past_the_first_slots_is_told_from_the_own_output_and_keeps_its_held_note() {
        // Ports 0..=69 are taken before "SYN" (index 70): past the bits of `midi_port_bit`.
        let ports = MidiPorts::default();
        for i in 0..70 {
            ports.assign(&format!("port {i}"));
        }
        let syn = ports.assign("SYN");
        assert_eq!(syn, 70);
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        s.track_mut(id).unwrap().mixer.input = MidiInput { device: Some("SYN"), channel: None }.route();
        let t = s.track(id).unwrap();
        let mut live = LiveNotes::default();
        let mut heard = |own: Option<MidiOutput<'_>>, events: &[LiveMidi]| {
            let mut log = Log::default();
            live.play(t, own, &mut log, events, Some(&ports), 512);
            log.0
        };
        let own = MidiOutput { device: "SYN", channel: 2 };
        assert!(heard(Some(own), &[LiveMidi { echo: true, ..ev(syn, 0x92, 60, 100) }]).is_empty(), "its own playback");
        // A key of the device the track listens to keeps sounding on the next block.
        assert_eq!(heard(None, &[ev(syn, 0x90, 64, 100)]), [(true, 64)]);
        assert!(heard(None, &[]).is_empty(), "not let go of by the next block");
        assert_eq!(heard(None, &[ev(syn, 0x80, 64, 0)]), [(false, 64)]);
    }

    #[test]
    fn a_held_echo_ends_on_its_note_off_after_the_track_output_moved_to_its_device() {
        let ports = MidiPorts::default();
        let syn = ports.assign("SYN");
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let t = s.track(id).unwrap();
        let echo = |status, data2| LiveMidi { echo: true, ..ev(syn, status, 60, data2) };
        let mut live = LiveNotes::default();
        let mut heard = |own: MidiOutput<'_>, events: &[LiveMidi]| {
            let mut log = Log::default();
            live.play(t, Some(own), &mut log, events, Some(&ports), 512);
            log.0
        };
        // Another track's playback, back from SYN on channel 3: this track plays it.
        assert_eq!(heard(MidiOutput { device: "Synth", channel: 2 }, &[echo(0x92, 100)]), [(true, 60)]);
        // Its output moves to SYN channel 3: the Note-Off of the note it holds still ends it.
        let own = MidiOutput { device: "SYN", channel: 2 };
        assert_eq!(heard(own, &[echo(0x82, 0)]), [(false, 60)]);
        assert!(heard(own, &[echo(0x92, 100), echo(0x82, 0)]).is_empty(), "its own playback is still not played");
    }

    #[test]
    fn a_ringing_audition_ends_with_a_reset_after_a_silent_run_or_the_cap() {
        let (mut live, mut log) = (LiveNotes::default(), Log::default());
        let ring = |live: &mut LiveNotes, log: &mut Log, note| {
            live.audition(log, [AuditionEvent::On { note, velocity: 100 }, AuditionEvent::Off { note }].into_iter(), false, 512, 1000);
            live.audition(log, std::iter::empty(), false, 1200, 1000);
            assert!(live.auditioning(), "the tail is over but the release may still ring");
        };
        let limits = (1800, 6000);
        // A release with gaps: one silent block, then sound again, does not end it.
        ring(&mut live, &mut log, 60);
        assert!(!live.audition_rendered(false, 0.5, 600, limits));
        assert!(!live.audition_rendered(false, 0.0, 600, limits));
        assert!(!live.audition_rendered(false, 0.5, 600, limits));
        assert!(live.auditioning(), "a gap shorter than the quiet run is not the end");
        // A run of silent blocks ends it, and the instrument is reset there, once.
        assert!(!live.audition_rendered(false, 0.0, 600, limits));
        assert!(!live.audition_rendered(false, 0.0, 600, limits));
        assert!(live.audition_rendered(false, 0.0, 600, limits), "silent for the quiet run: reset");
        assert!(!live.auditioning());
        assert!(!live.audition_rendered(false, 0.0, 600, limits), "the reset is asked for once");
        // Still heard all the way to the cap: reset there too.
        ring(&mut live, &mut log, 62);
        let mut blocks = 1;
        while !live.audition_rendered(false, 0.5, 600, limits) {
            blocks += 1;
            assert!(blocks < 100, "the cap ends it");
        }
        assert!(!live.auditioning(), "nothing is left to render after the reset");
        // While playing, the watch waits however long, silent or not; when the playback runs
        // to its end (no reset there), it goes on and ends with a reset.
        ring(&mut live, &mut log, 64);
        for _ in 0..100 {
            assert!(!live.audition_rendered(true, 0.0, 600, limits));
        }
        assert!(live.auditioning(), "still watched after playback ran past the cap");
        assert!(!live.audition_rendered(false, 0.0, 600, limits));
        assert!(!live.audition_rendered(false, 0.0, 600, limits));
        assert!(live.audition_rendered(false, 0.0, 600, limits), "stopped: a silent run ends it with a reset");
    }

    #[test]
    fn a_held_audition_outlasts_the_ring_cap() {
        let (mut live, mut log) = (LiveNotes::default(), Log::default());
        live.audition(&mut log, [AuditionEvent::On { note: 60, velocity: 100 }].into_iter(), false, 512, 1000);
        // Well past the tail and the cap, also through a sound that has died away.
        for _ in 0..100 {
            live.audition(&mut log, std::iter::empty(), false, 512, 1000);
            assert!(!live.audition_rendered(false, 0.0, 512, (600, 5000)), "a note still held is never reset");
        }
        assert!(live.holds(60) && live.auditioning());
    }

    #[test]
    fn every_auditioned_note_on_gets_its_note_off_unless_something_else_holds_the_pitch() {
        let (mut live, mut log) = (LiveNotes::default(), Log::default());
        let on = |note| AuditionEvent::On { note, velocity: 100 };
        live.audition(&mut log, [on(60), on(64)].into_iter(), false, 512, 1000);
        assert!(live.holds(60) && live.holds(64) && live.auditioning());
        // The clips hold 64 too: its audition's release leaves the clip's note sounding.
        live.set_clip_notes([64]);
        live.audition(&mut log, [AuditionEvent::Off { note: 60 }, AuditionEvent::Off { note: 64 }].into_iter(), false, 512, 1000);
        assert_eq!(log.0, [(true, 60), (true, 64), (false, 60)]);
        assert!(!live.holds(60) && !live.holds(64), "nothing auditioned is left held");
        // A second release changes nothing; the tail runs out over the blocks that follow.
        live.audition(&mut log, [AuditionEvent::Off { note: 60 }].into_iter(), false, 512, 1000);
        assert_eq!(log.0.len(), 3);
        live.audition(&mut log, std::iter::empty(), false, 600, 1000);
        live.audition(&mut log, std::iter::empty(), false, 600, 1000);
        // The tail's last block is rendered silent: the instrument rang out.
        assert!(live.audition_rendered(false, 0.0, 600, (600, 10_000)), "silent for the quiet run: the instrument is reset");
        assert!(!live.auditioning(), "the tail is over");
    }

    #[test]
    fn changing_the_track_input_releases_the_owners_it_no_longer_takes() {
        let ports = MidiPorts::default();
        let (keys, pad) = (ports.assign("Keys"), ports.assign("Pad"));
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let mut live = LiveNotes::default();
        let mut step = |s: &soundcraft_model::Session, events: &[LiveMidi]| {
            let mut log = Log::default();
            live.reconcile(s.track(id).unwrap(), 0, Some(&ports), &mut log);
            live.play(s.track(id).unwrap(), None, &mut log, events, Some(&ports), 512);
            log.0
        };
        // All devices: Keys holds 60 (with its pedal down, and 61 sustained), Pad holds 62 and 60.
        let held = [
            ev(keys, 0xB0, 64, 127),
            ev(keys, 0x90, 60, 100),
            ev(keys, 0x90, 61, 100),
            ev(keys, 0x80, 61, 0),
            ev(pad, 0x91, 62, 100),
            ev(pad, 0x91, 60, 100),
        ];
        assert_eq!(step(&s, &held).len(), 4);
        // The track now listens to Pad only. Keys' notes end at once, with no event at all; the
        // pitch Pad also holds stays.
        s.track_mut(id).unwrap().mixer.input = MidiInput { device: Some("Pad"), channel: None }.route();
        assert_eq!(step(&s, &[]), [(false, 61)]);
        // Keys' late releases are not for this track any more and change nothing.
        assert_eq!(step(&s, &[ev(keys, 0x80, 60, 0), ev(keys, 0xB0, 64, 0)]), []);
        // Pad on another channel: its channel-2 notes end.
        s.track_mut(id).unwrap().mixer.input = MidiInput { device: Some("Pad"), channel: Some(4) }.route();
        assert_eq!(step(&s, &[]), [(false, 60), (false, 62)]);
        // The same choice again releases nothing that is still taken.
        assert_eq!(step(&s, &[ev(pad, 0x94, 70, 100)]), [(true, 70)]);
        assert_eq!(step(&s, &[]), []);
        assert_eq!(step(&s, &[ev(pad, 0x84, 70, 0)]), [(false, 70)]);
    }

    #[test]
    fn a_live_release_leaves_a_pitch_that_a_clip_holds() {
        let mut live = LiveNotes::default();
        live.set_clip_notes([60]);
        assert_eq!(play(&mut live, &[ev(0, 0x90, 60, 100), ev(0, 0x90, 64, 100)]), [(true, 60), (true, 64)]);
        assert!(live.holds(60) && !live.holds(61));
        assert_eq!(play(&mut live, &[ev(0, 0x80, 60, 0), ev(0, 0x80, 64, 0)]), [(false, 64)], "the clip's note goes on");
        // The same for the pedal, All Notes Off and a port that lost its input.
        play(&mut live, &[ev(0, 0xB0, 64, 127), ev(0, 0x90, 60, 100), ev(0, 0x80, 60, 0)]);
        assert_eq!(play(&mut live, &[ev(0, 0xB0, 64, 0)]), []);
        play(&mut live, &[ev(0, 0x90, 60, 100), ev(0, 0x90, 67, 100)]);
        assert_eq!(play(&mut live, &[ev(0, 0xB0, 123, 0)]), [(false, 67)]);
        play(&mut live, &[ev(0, 0x90, 60, 100)]);
        let mut log = Log::default();
        live.release_ports(midi_port_bit(0), &mut log);
        assert!(log.0.is_empty());
        // Once the clip's note is over, a live release ends the pitch as usual.
        live.set_clip_notes([]);
        assert_eq!(play(&mut live, &[ev(0, 0x90, 60, 100), ev(0, 0x80, 60, 0)]), [(true, 60), (false, 60)]);
    }

    #[test]
    fn a_live_release_does_not_end_a_note_before_the_clips_held_back_note_off() {
        let at = |offset, status| LiveMidi { offset, ..ev(0, status, 60, 100) };
        let s = {
            let mut s = soundcraft_model::Session::default();
            s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
            s
        };
        let t = &s.tracks[0];
        // A key holds pitch 60, which a clip plays too. In this block the clip's note ends at
        // sample 400 (its note-off is held back, as the key is down) and the key goes up at
        // sample 32, or at sample 450: the note ends at the later of the two.
        for (release, ends) in [(32, 400), (450, 450)] {
            let (mut live, mut log) = (LiveNotes::default(), Log::default());
            live.set_clip_notes([60]);
            live.play(t, None, &mut log, &[at(0, 0x90)], None, 512);
            live.begin_block();
            live.clip_off_held_back(60, 400);
            live.set_clip_notes([]);
            live.play(t, None, &mut log, &[at(release, 0x80)], None, 512);
            assert_eq!((log.0.last(), log.2.as_slice()), (Some(&(false, 60)), &[ends][..]), "key up at {release}");
        }
        // What the clips' note-offs at `offs` and the live events of one block come to: the
        // offsets of the note-offs the instrument gets.
        let block = |offs: &[usize], events: &[LiveMidi]| {
            let (mut live, mut log) = (LiveNotes::default(), Log::default());
            live.set_clip_notes([60]);
            live.play(t, None, &mut log, &[at(0, 0x90)], None, 512);
            live.begin_block();
            offs.iter().for_each(|off| live.clip_off_held_back(60, *off));
            live.set_clip_notes([]);
            live.play(t, None, &mut log, events, None, 512);
            (log.2, live.holds(60))
        };
        // The key goes up and down again before the clip's note would have ended: no note-off,
        // or it would end the new press. The key going up once more ends the note there, or at
        // the clip's note-off when that is later.
        assert_eq!(block(&[400], &[at(32, 0x80), at(200, 0x90)]), (vec![], true));
        // The key goes up, the clip's note ends, and the key goes down again: the clip's
        // note-off is sent where it was, so the instrument lets go before the new press. When
        // the clip's note had ended before the key went up, the note ends where the key went up.
        assert_eq!(block(&[100], &[at(50, 0x80), at(200, 0x90)]), (vec![100], true));
        assert_eq!(block(&[20], &[at(50, 0x80), at(200, 0x90)]), (vec![50], true));
        assert_eq!(block(&[100], &[at(50, 0x80), at(200, 0x90), at(300, 0x80)]), (vec![100, 300], false));
        assert_eq!(block(&[400], &[at(32, 0x80), at(200, 0x90), at(300, 0x80)]), (vec![400], false));
        assert_eq!(block(&[400], &[at(32, 0x80), at(200, 0x90), at(450, 0x80)]), (vec![450], false));
        // Two clip notes of the pitch end in the block, at 100 and at 400 (the second started in
        // between). The key goes up at 300: the second clip note lasts to its end. The key goes
        // up at 50: both clip note-offs are sent, so the gap between the two notes stays.
        assert_eq!(block(&[100, 400], &[at(300, 0x80)]), (vec![400], false));
        assert_eq!(block(&[100, 400], &[at(50, 0x80)]), (vec![100, 400], false));
        // Nothing is carried into the next block: a release there ends the note where it is.
        let (mut live, mut log) = (LiveNotes::default(), Log::default());
        live.play(t, None, &mut log, &[at(0, 0x90)], None, 512);
        live.clip_off_held_back(60, 400);
        live.begin_block();
        live.play(t, None, &mut log, &[at(32, 0x80)], None, 512);
        assert_eq!(log.2, [32]);
    }

    #[test]
    fn a_live_release_is_weighed_against_what_the_clips_hold_where_the_key_goes_up() {
        let at = |offset, status| LiveMidi { offset, ..ev(0, status, 60, 100) };
        let mut s = soundcraft_model::Session::default();
        s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let t = &s.tracks[0];
        // A key holds pitch 60. In this block the clips hold it from the start when `held`, and strike (`true`) or end
        // it at `clips`; they hold it at the block's end when `ends_held`. The offsets of the note-offs that come of it.
        let block = |held: bool, clips: &[(usize, bool)], ends_held: bool, events: &[LiveMidi]| {
            let (mut live, mut log) = (LiveNotes::default(), Log::default());
            live.set_clip_notes(held.then_some(60));
            live.play(t, None, &mut log, &[at(0, 0x90)], None, 512);
            live.begin_block();
            live.set_clip_start(held.then_some(60));
            for &(offset, strike) in clips {
                if strike {
                    live.clip_note(60, offset, true);
                } else {
                    live.clip_off_held_back(60, offset);
                }
            }
            live.set_clip_notes(ends_held.then_some(60));
            live.play(t, None, &mut log, events, None, 512);
            log.2
        };
        // Struck after the key goes up: the key's note ends where it goes up.
        assert_eq!(block(false, &[(300, true)], true, &[at(50, 0x80)]), [50]);
        assert_eq!(block(false, &[(300, true)], true, &[at(400, 0x80)]), Vec::<usize>::new());
        assert_eq!(block(false, &[(300, true), (400, false)], false, &[at(50, 0x80)]), [400, 50]);
        assert_eq!(block(false, &[(300, true), (400, false)], false, &[at(50, 0x80), at(200, 0x90)]), [50]);
        // Ended and struck again: the gap between stays.
        let again = [(100, false), (300, true)];
        assert_eq!(block(true, &again, true, &[at(50, 0x80)]), [100]);
        assert_eq!(block(true, &again, true, &[at(150, 0x80)]), [150]);
        assert_eq!(block(true, &again, true, &[at(400, 0x80)]), Vec::<usize>::new());
        // Struck again on the sample where it ends: a note-off there would end the new note.
        let legato = [(100, false), (100, true)];
        assert_eq!(block(true, &legato, true, &[at(50, 0x80)]), Vec::<usize>::new());
        assert_eq!(block(true, &legato, true, &[at(200, 0x80)]), Vec::<usize>::new());
        assert_eq!(block(true, &legato, true, &[at(50, 0x80), at(200, 0x90)]), Vec::<usize>::new());
        // A block with as many clip note-ons as the table takes is still told apart; with more, the clips count as they
        // end the block.
        for (more, expected) in [(0, vec![50]), (1, vec![])] {
            let mut strikes = vec![(300, true)];
            strikes.resize(MAX_CLIP_EVENTS + more, (300, true));
            assert_eq!(block(false, &strikes, true, &[at(50, 0x80)]), expected);
        }
        // Past the note-offs that can be held back, a release does not wait for one that is never sent.
        let (mut live, mut log) = (LiveNotes::default(), Log::default());
        live.play(t, None, &mut log, &[at(0, 0x90)], None, 512);
        live.begin_block();
        (0..MAX_CLIP_OFFS).for_each(|offset| live.clip_off_held_back(62, offset));
        live.clip_note(60, 100, true);
        live.clip_off_held_back(60, 300);
        live.play(t, None, &mut log, &[at(200, 0x80)], None, 512);
        assert_eq!(log.2, [200]);
    }

    #[test]
    fn a_pitch_held_by_two_owners_sounds_until_both_release_it() {
        // Two devices, and two channels of one device, on a track that takes all of them.
        for (a, b) in [(ev(0, 0x90, 60, 100), ev(1, 0x90, 60, 90)), (ev(0, 0x90, 60, 100), ev(0, 0x91, 60, 90))] {
            let off = |e: LiveMidi| LiveMidi { status: 0x80 | (e.status & 0x0F), ..e };
            let mut live = LiveNotes::default();
            assert_eq!(play(&mut live, &[a, b]), [(true, 60), (true, 60)]);
            assert_eq!(play(&mut live, &[off(a)]), [], "the other owner still holds the key");
            assert!(live.active());
            assert_eq!(play(&mut live, &[off(a)]), [], "a second release by the same owner changes nothing");
            assert_eq!(play(&mut live, &[off(b)]), [(false, 60)]);
            assert!(!live.active());
        }
    }

    #[test]
    fn each_owner_has_its_own_sustain_pedal() {
        let mut live = LiveNotes::default();
        // Port 0 has its pedal down; port 1 does not.
        assert_eq!(play(&mut live, &[ev(0, 0xB0, 64, 127), ev(0, 0x90, 60, 100), ev(1, 0x90, 64, 100)]), [(true, 60), (true, 64)]);
        assert_eq!(play(&mut live, &[ev(1, 0x80, 64, 0)]), [(false, 64)], "another owner's pedal does not hold this note");
        assert_eq!(play(&mut live, &[ev(0, 0x80, 60, 0)]), [], "its own pedal does");
        assert_eq!(play(&mut live, &[ev(1, 0xB0, 64, 127), ev(1, 0xB0, 64, 0)]), [], "and another owner's pedal up does not end it");
        assert_eq!(play(&mut live, &[ev(0, 0xB0, 64, 0)]), [(false, 60)]);
        assert!(!live.active());
        // A sustained pitch another owner holds down stays until that key goes up.
        assert_eq!(
            play(&mut live, &[ev(0, 0xB0, 64, 127), ev(0, 0x90, 60, 100), ev(0, 0x80, 60, 0), ev(1, 0x90, 60, 100)]),
            [(true, 60), (true, 60)]
        );
        assert_eq!(play(&mut live, &[ev(0, 0xB0, 64, 0)]), []);
        assert_eq!(play(&mut live, &[ev(1, 0x80, 60, 0)]), [(false, 60)]);
    }

    #[test]
    fn all_notes_off_and_lost_events_release_one_owner_only() {
        let mut live = LiveNotes::default();
        play(&mut live, &[ev(0, 0x90, 60, 100), ev(0, 0x90, 62, 100), ev(1, 0x90, 62, 100), ev(1, 0x90, 67, 100), ev(1, 0xB0, 64, 127)]);
        // All Notes Off on port 0, channel 1: 62 is still held by port 1.
        assert_eq!(play(&mut live, &[ev(0, 0xB0, 123, 0)]), [(false, 60)]);
        // Port 1 lost events: its keys and its pedal go, whatever was dropped.
        let mut log = Log::default();
        live.release_ports(midi_port_bit(0), &mut log);
        assert!(log.0.is_empty() && live.active(), "port 0 holds nothing");
        live.release_ports(midi_port_bit(1), &mut log);
        assert_eq!(log.0, [(false, 62), (false, 67)]);
        assert!(!live.active());
        // A port without an index is covered by the top bit.
        play(&mut live, &[ev(u8::MAX, 0x90, 40, 100)]);
        live.release_ports(midi_port_bit(u8::MAX), &mut log);
        assert!(!live.active());
    }

    #[test]
    fn owners_beyond_the_table_share_one_place_and_never_leave_a_note_on() {
        let mut live = LiveNotes::default();
        // 16 channels of port 0 fill the table; port 1 then shares the last place.
        let ons: Vec<LiveMidi> = (0..16u8).map(|ch| ev(0, 0x90 | ch, 60 + ch, 100)).chain([ev(1, 0x90, 100, 100), ev(2, 0x90, 100, 100)]).collect();
        assert_eq!(play(&mut live, &ons).len(), 18);
        // In the shared place the first release ends the pitch (the documented bound).
        assert_eq!(play(&mut live, &[ev(1, 0x80, 100, 0)]), [(false, 100)]);
        assert_eq!(play(&mut live, &[ev(2, 0x80, 100, 0)]), []);
        let offs: Vec<LiveMidi> = (0..16u8).map(|ch| ev(0, 0x80 | ch, 60 + ch, 0)).collect();
        assert_eq!(play(&mut live, &offs).len(), 16);
        assert!(!live.active(), "every place is free again");
        // Places are reused: a new owner gets its own.
        assert_eq!(play(&mut live, &[ev(5, 0x90, 50, 1), ev(6, 0x90, 50, 1), ev(5, 0x80, 50, 0)]), [(true, 50), (true, 50)]);
    }

    #[test]
    fn a_source_that_never_joined_the_shared_place_does_not_act_on_it() {
        let mut live = LiveNotes::default();
        // 16 channels of port 0 fill the table; ports 1 and 2 share the last place.
        let ons: Vec<LiveMidi> = (0..16u8).map(|ch| ev(0, 0x90 | ch, 60 + ch, 100)).chain([ev(1, 0x90, 100, 100), ev(2, 0x90, 101, 100)]).collect();
        assert_eq!(play(&mut live, &ons).len(), 18);
        // Port 7 holds nothing here (its key went down before the track listened): its note-off,
        // its pedal-up and its All Notes Off are not for the notes of ports 1 and 2.
        assert_eq!(play(&mut live, &[ev(7, 0x80, 100, 0), ev(7, 0xB0, 64, 0), ev(7, 0xB0, 123, 0)]), []);
        // Neither is another channel of port 1.
        assert_eq!(play(&mut live, &[ev(1, 0x83, 100, 0)]), []);
        assert!(live.holds(100) && live.holds(101));
        // Port 7 loses its input: the shared place, which it is not in, keeps its notes.
        let mut log = Log::default();
        assert!(!live.release_ports(midi_port_bit(7), &mut log));
        assert!(log.0.is_empty() && live.holds(100) && live.holds(101), "{:?}", log.0);
        // Port 1 is in it: the place goes, with what the others hold there (it does not know
        // whose is whose; the place was channel 16 of port 0 before it was shared).
        live.release_ports(midi_port_bit(1), &mut log);
        assert_eq!(log.0, [(false, 75), (false, 100), (false, 101)]);
        assert!(live.holds(60), "port 0 keeps its own places");
        // The owners that did join still release there.
        play(&mut live, &[ev(1, 0x90, 100, 100)]);
        assert_eq!(play(&mut live, &[ev(1, 0x80, 100, 0)]), [(false, 100)]);
    }

    #[test]
    fn an_owner_in_the_shared_place_gets_no_second_place_and_its_releases_are_found() {
        let mut live = LiveNotes::default();
        // Port 0 holds one key on each of its 16 channels: the table is full.
        let ons: Vec<LiveMidi> = (0..16u8).map(|ch| ev(0, 0x90 | ch, 60 + ch, 100)).collect();
        assert_eq!(play(&mut live, &ons).len(), 16);
        // Port 1 presses 100: the shared place. Port 0 then frees a place, and port 1 presses 101.
        assert_eq!(play(&mut live, &[ev(1, 0x90, 100, 100), ev(0, 0x80, 60, 0), ev(1, 0x90, 101, 100)]), [(true, 100), (false, 60), (true, 101)]);
        // Both of port 1's keys end with their releases.
        assert_eq!(play(&mut live, &[ev(1, 0x80, 100, 0)]), [(false, 100)]);
        assert_eq!(play(&mut live, &[ev(1, 0x80, 101, 0)]), [(false, 101)]);
        // The same for the pedal: down in the shared place, a place comes free, up.
        assert_eq!(play(&mut live, &[ev(0, 0x90, 60, 100), ev(1, 0xB0, 64, 127), ev(1, 0x90, 100, 100), ev(1, 0x80, 100, 0)]).len(), 2);
        // (Port 0's new key is in the shared place as well, which is in use: that pedal holds it.)
        assert_eq!(play(&mut live, &[ev(0, 0x80, 60, 0), ev(1, 0x90, 101, 100), ev(1, 0x80, 101, 0)]), [(true, 101)]);
        assert_eq!(play(&mut live, &[ev(1, 0xB0, 64, 0)]), [(false, 60), (false, 100), (false, 101)]);
        // Once nothing is shared any more, a new owner gets a place of its own again.
        let offs: Vec<LiveMidi> = (1..16u8).map(|ch| ev(0, 0x80 | ch, 60 + ch, 0)).collect();
        assert_eq!(play(&mut live, &offs).len(), 15);
        assert!(!live.active());
        assert_eq!(play(&mut live, &[ev(1, 0x90, 50, 1), ev(2, 0x90, 50, 1), ev(1, 0x80, 50, 0)]), [(true, 50), (true, 50)]);
    }

    #[test]
    fn an_input_change_releases_the_shared_place_when_it_drops_any_owner_in_it() {
        let ports = MidiPorts::default();
        let (keys, pad, wind) = (ports.assign("Keys"), ports.assign("Pad"), ports.assign("Wind"));
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let mut live = LiveNotes::default();
        let mut step = |s: &soundcraft_model::Session, events: &[LiveMidi]| {
            let mut log = Log::default();
            live.reconcile(s.track(id).unwrap(), 0, Some(&ports), &mut log);
            live.play(s.track(id).unwrap(), None, &mut log, events, Some(&ports), 512);
            log.0
        };
        // Keys fills the table; the last place is its channel 16, and Pad then Wind share it.
        let ons: Vec<LiveMidi> =
            (0..16u8).map(|ch| ev(keys, 0x90 | ch, 40 + ch, 100)).chain([ev(pad, 0x9F, 100, 100), ev(wind, 0x9F, 101, 100)]).collect();
        assert_eq!(step(&s, &ons).len(), 18);
        // The same input again: the shared place stays.
        assert_eq!(step(&s, &[]), []);
        // Keys only, channel 16: the place's first owner is still taken, Pad and Wind are not.
        // Their releases would no longer be heard, so everything in the shared place ends now.
        s.track_mut(id).unwrap().mixer.input = MidiInput { device: Some("Keys"), channel: Some(15) }.route();
        let mut ended = step(&s, &[]);
        ended.sort_unstable();
        let mut want: Vec<(bool, u8)> = (40..56u8).chain([100, 101]).map(|n| (false, n)).collect();
        want.sort_unstable();
        assert_eq!(ended, want);
        assert!(!live.active());
    }

    #[test]
    fn controllers_of_a_source_that_went_away_are_forgotten_and_the_others_kept() {
        let ports = MidiPorts::default();
        let (keys, pad) = (ports.assign("Keys"), ports.assign("Pad"));
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        let mut live = LiveNotes::default();
        let mut log = Log::default();
        // Keys bends and moves the mod wheel; Pad then takes the mod wheel over and sets the volume.
        let events = [ev(keys, 0xE0, 0, 0x7F), ev(keys, 0xB0, 1, 20), ev(pad, 0xB1, 1, 90), ev(pad, 0xB1, 7, 100), ev(pad, 0xA1, 60, 9)];
        live.play(s.track(id).unwrap(), None, &mut log, &events, Some(&ports), 512);
        assert_eq!(log.1.len(), 5);
        // Pad lost input: Keys' bend and its mod wheel value are left. The strip resets the
        // instrument's controllers and sends those again.
        assert!(!live.reconcile(s.track(id).unwrap(), 0, Some(&ports), &mut log), "nothing went away");
        assert!(live.reconcile(s.track(id).unwrap(), midi_port_bit(pad), Some(&ports), &mut log));
        let mut log = Log::default();
        live.resend_controllers(&mut log);
        assert_eq!(log.1, [[0xE0, 0, 0x7F], [0xB0, 1, 20]], "the wheel goes back to the value Keys gave it");
        assert!(!live.reconcile(s.track(id).unwrap(), midi_port_bit(pad), Some(&ports), &mut log), "once");
        // Both set the mod wheel, Pad last. When Pad goes, the wheel is Keys' again; while
        // both are there, what is sent again ends at the newer value.
        let mut log = Log::default();
        live.play(s.track(id).unwrap(), None, &mut log, &[ev(keys, 0xB0, 1, 20), ev(pad, 0xB1, 1, 90)], Some(&ports), 512);
        let mut log = Log::default();
        live.resend_controllers(&mut log);
        assert_eq!(log.1, [[0xE0, 0, 0x7F], [0xB0, 1, 20], [0xB0, 1, 90]], "oldest first");
        assert!(live.reconcile(s.track(id).unwrap(), midi_port_bit(pad), Some(&ports), &mut log));
        let mut log = Log::default();
        live.resend_controllers(&mut log);
        assert_eq!(log.1, [[0xE0, 0, 0x7F], [0xB0, 1, 20]], "the value of the source that stays");
        // The track stops listening to Keys: its bend and its wheel go too.
        s.track_mut(id).unwrap().mixer.input = MidiInput { device: Some("Pad"), channel: None }.route();
        assert!(live.reconcile(s.track(id).unwrap(), 0, Some(&ports), &mut log));
        let mut log = Log::default();
        live.resend_controllers(&mut log);
        assert!(log.1.is_empty());
    }

    #[test]
    fn more_controller_values_than_the_table_holds_forget_the_oldest() {
        let mut live = LiveNotes::default();
        let mut log = Log::default();
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        // One more controller than fits (64, the sustain pedal, is not one of them: the host
        // handles it), then one of them again: it is kept once.
        let mut events: Vec<LiveMidi> = (0..=MAX_LIVE_CTRLS + 1).map(|n| ev(0, 0xB0, n as u8, 1)).collect();
        events.push(ev(0, 0xB0, 5, 99));
        live.play(s.track(id).unwrap(), None, &mut log, &events, None, 512);
        let mut log = Log::default();
        live.resend_controllers(&mut log);
        assert_eq!(log.1.len(), MAX_LIVE_CTRLS);
        assert!(!log.1.contains(&[0xB0, 0, 1]), "the oldest value went");
        assert_eq!(log.1.last(), Some(&[0xB0, 5, 99]), "the newest is sent last, and replaced its earlier value");
        assert!(!log.1.contains(&[0xB0, 5, 1]));
    }

    #[test]
    fn a_source_whose_controller_value_was_forgotten_still_has_the_controllers_reset_when_it_goes() {
        let ports = MidiPorts::default();
        let (keys, pad) = (ports.assign("Keys"), ports.assign("Pad"));
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        // Keys bends the pitch; Pad then sets enough controllers to push that value out.
        let filled = |live: &mut LiveNotes| {
            let mut events = vec![ev(keys, 0xE0, 0, 0x7F)];
            events.extend((0..MAX_LIVE_CTRLS).map(|n| ev(pad, 0xB1, n as u8, 1)));
            live.play(s.track(id).unwrap(), None, &mut Log::default(), &events, Some(&ports), 512);
        };
        let mut live = LiveNotes::default();
        filled(&mut live);
        let mut log = Log::default();
        live.resend_controllers(&mut log);
        assert!(!log.1.iter().any(|m| m[0] == 0xE0), "the bend is no longer in the table");
        // Keys is unplugged: the instrument still has its bend, so the controllers are reset.
        assert!(!live.reconcile(s.track(id).unwrap(), midi_port_bit(7), Some(&ports), &mut log), "another port: nothing to do");
        assert!(live.reconcile(s.track(id).unwrap(), midi_port_bit(keys), Some(&ports), &mut log));
        assert!(!live.reconcile(s.track(id).unwrap(), midi_port_bit(keys), Some(&ports), &mut log), "once");
        // The same when the track stops listening to Keys.
        let mut live = LiveNotes::default();
        filled(&mut live);
        let mut pad_only = s.clone();
        pad_only.track_mut(id).unwrap().mixer.input = MidiInput { device: Some("Pad"), channel: None }.route();
        assert!(!live.reconcile(s.track(id).unwrap(), 0, Some(&ports), &mut log), "the input still takes Keys");
        assert!(live.reconcile(pad_only.track(id).unwrap(), 0, Some(&ports), &mut log));
        assert!(!live.reconcile(pad_only.track(id).unwrap(), 0, Some(&ports), &mut log), "once");
    }

    #[test]
    fn a_control_port_plays_only_on_a_track_that_chose_it() {
        let ports = MidiPorts::default();
        let control = ports.assign("Oxygen Pro Mini Mackie/HUI");
        let mut s = soundcraft_model::Session::default();
        let id = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, None);
        // What the keyboard sent there while its controls were used: a high note, and controller 1.
        let sent = [ev(control, 0x90, 96, 127), ev(control, 0x90, 96, 0), ev(control, 0xB0, 1, 71)];
        let mut log = Log::default();
        LiveNotes::default().play(s.track(id).unwrap(), None, &mut log, &sent, Some(&ports), 512);
        assert!(log.0.is_empty() && log.1.is_empty(), "{:?} {:?}", log.0, log.1);
        s.track_mut(id).unwrap().mixer.input = MidiInput { device: Some("Oxygen Pro Mini Mackie/HUI"), channel: None }.route();
        LiveNotes::default().play(s.track(id).unwrap(), None, &mut log, &sent, Some(&ports), 512);
        assert_eq!((log.0, log.1), (vec![(true, 96), (false, 96)], vec![[0xB0, 1, 71]]));
    }

    #[test]
    fn ports_keep_their_index_and_run_out_gracefully() {
        let p = MidiPorts::default();
        assert_eq!((p.assign("Keys"), p.assign("Pad"), p.assign("Keys")), (0, 1, 0));
        assert_eq!((p.name(1), p.name(2), p.name(u8::MAX)), (Some("Pad"), None, None));
        for i in 2..MAX_MIDI_PORTS {
            p.assign(&format!("port {i}"));
        }
        assert_eq!(p.assign("one too many"), u8::MAX);
    }

    #[test]
    fn note_set_covers_all_128_notes() {
        let mut s = NoteSet::default();
        for n in [0u8, 63, 64, 127] {
            assert!(!s.has(n));
            s.set(n, true);
            assert!(s.has(n));
        }
        s.set(64, false);
        assert!(!s.has(64) && s.has(63) && !s.is_empty());
    }
}
