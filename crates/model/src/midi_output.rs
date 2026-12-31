//! The external MIDI output of a MIDI or instrument track, kept in the session's edit flags.

use crate::{EditState, TrackId};

/// Edit flags `midi.out.<track id>=<channel>:<device>` hold each track's MIDI output.
const PREFIX: &str = "midi.out.";

/// Where a MIDI or instrument track plays its clips outside SoundCraft: one output port and one
/// channel. Every event of the track goes out on that channel, whatever channel it was recorded
/// on. A track without one sends no MIDI to external gear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiOutput<'a> {
    /// Output port label, as the MIDI output list shows it.
    pub device: &'a str,
    /// MIDI channel 0..=15.
    pub channel: u8,
}

impl<'a> MidiOutput<'a> {
    /// The output of `track`. Does not allocate, also where a flag value cannot be read (the
    /// audio callback and the MIDI output worker call it).
    pub fn of(edit: &'a EditState, track: TrackId) -> Option<MidiOutput<'a>> {
        Self::all(edit).find_map(|(id, out)| (id == track).then_some(out))
    }

    /// Every track's output; a value that cannot be read is skipped. Does not allocate.
    pub fn all(edit: &'a EditState) -> impl Iterator<Item = (TrackId, MidiOutput<'a>)> + 'a {
        edit.flags.range::<str, _>((std::ops::Bound::Included(PREFIX), std::ops::Bound::Unbounded)).take_while(|f| f.starts_with(PREFIX)).filter_map(
            |f| {
                let (id, value) = f.get(PREFIX.len()..)?.split_once('=')?;
                Some((TrackId(id.parse().ok()?), Self::read(value).ok()?))
            },
        )
    }

    /// Reads `<channel 1-16>:<device>`, the form `track.midi_output` takes after `MIDI:`.
    /// Anything else is an error that names what is wrong.
    pub fn parse(value: &'a str) -> Result<MidiOutput<'a>, String> {
        Self::read(value).map_err(|e| e.to_string())
    }

    /// [`MidiOutput::parse`] with an error that only borrows from `value`, so reading a value,
    /// also a malformed one from a hand-edited or older session, does not allocate.
    pub fn read(value: &'a str) -> Result<MidiOutput<'a>, MidiOutputError<'a>> {
        let (channel, device) = value.split_once(':').ok_or(MidiOutputError::Form(value))?;
        let channel = channel.parse::<u8>().ok().filter(|c| (1..=16).contains(c)).ok_or(MidiOutputError::Channel(channel))?;
        // Listed port names are trimmed (`tidy_port_name`), so a name is matched without the
        // spaces around it.
        let device = device.trim();
        if device.is_empty() || device == "*" {
            return Err(MidiOutputError::Device(device));
        }
        Ok(MidiOutput { device, channel: channel - 1 })
    }

    /// The text `track.midi_output` takes and returns: `MIDI:<channel 1-16>:<device>`.
    pub fn route(&self) -> String {
        format!("MIDI:{}:{}", self.channel + 1, self.device)
    }

    /// Point `track` at `output`, or clear its output with `None`.
    pub fn store(edit: &mut EditState, track: TrackId, output: Option<MidiOutput<'_>>) {
        let key = format!("{PREFIX}{}=", track.0);
        edit.flags.retain(|f| !f.starts_with(&key));
        if let Some(out) = output {
            edit.flags.insert(format!("{key}{}:{}", out.channel + 1, out.device));
        }
    }

    /// Short text for the track's output selector.
    pub fn label(&self) -> String {
        format!("{} ch {}", self.device, self.channel + 1)
    }
}

/// What is wrong with a MIDI output value ([`MidiOutput::read`]): the part it names is borrowed
/// from the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiOutputError<'a> {
    /// Not `<channel 1-16>:<device>`.
    Form(&'a str),
    /// The channel is not 1-16.
    Channel(&'a str),
    /// No device, or `*`.
    Device(&'a str),
}

impl std::fmt::Display for MidiOutputError<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Form(value) => write!(f, "`{value}` is not <channel 1-16>:<device>"),
            Self::Channel(channel) => write!(f, "MIDI output channel `{channel}` is not 1-16 (an output names one channel)"),
            Self::Device(device) => write!(f, "MIDI output device `{device}` must name one port"),
        }
    }
}

/// Whether the MIDI input port named `input` (as the MIDI input list names it) and the output
/// port labelled `output` (as the MIDI output list labels it) are one device, so that what is
/// sent to the output can come straight back on the input (an IAC bus, a virtual port, a device
/// that echoes what it receives).
///
/// The names are compared, as nothing else ties an input to an output across systems: CoreMIDI
/// and WinMM give both directions of a port the same name (IAC Driver Bus 1, a teVirtualMIDI
/// port, a USB interface's DIN port). Also told apart as the lists do: ALSA's client prefix and
/// address (`Client:Port 28:0`), WinMM's `MIDIIN2 (Model 12)` / `MIDIOUT2 (Model 12)` for a
/// device's further ports, and the number a list adds to a repeated name (`Keys (2)`), which is
/// not the same on both lists: two devices with one name count as one. A WinMM device's ports
/// keep their number: `MIDIIN2 (Model 12)` is `MIDIOUT2 (Model 12)`, and the plain `Model 12` is
/// its first port, not `MIDIOUT2 (Model 12)`. WinMM cuts names at 31 characters, which takes the
/// `)` and more off a long one (`MIDIOUT2 (Focusrite Scarlett 18`): the cut name is compared as
/// the start of the other. ALSA's loopback ports keep their number too
/// (`Midi Through 0`, `Midi Through:Midi Through Port-0 14:0`): ports with different numbers are
/// different ports. The plain `Midi Through` the lists show while there is only one is that one.
/// Does not allocate.
pub fn same_midi_device(input: &str, output: &str) -> bool {
    let (a, b) = (device_base(input), device_base(output));
    let same_base = a.base == b.base || (a.cut && b.base.starts_with(a.base)) || (b.cut && a.base.starts_with(b.base));
    match (through_port(a.base), through_port(b.base)) {
        (Some(a), Some(b)) => a.is_none() || b.is_none() || a == b,
        (None, None) => !a.base.is_empty() && !b.base.is_empty() && same_base && a.number == b.number,
        _ => false,
    }
}

/// For an ALSA loopback port (`Midi Through`, `Midi Through 1`, `Midi Through Port-1`), its
/// number, `None` when the name has none.
fn through_port(base: &str) -> Option<Option<&str>> {
    let rest = base.strip_prefix("Midi Through")?;
    if rest.is_empty() {
        return Some(None);
    }
    let n = rest.strip_prefix(" Port-").or_else(|| rest.strip_prefix(' '))?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(Some(n))
}

/// What [`device_base`] makes of a port name.
struct DeviceBase<'a> {
    /// The part of the name that is the same for its input and its output.
    base: &'a str,
    /// The number of a WinMM device's port: 1 for the plain name, `n` for `MIDIINn (…)` and
    /// `MIDIOUTn (…)`.
    number: u32,
    /// WinMM cut the name (`MIDIINn (…` at its 31 characters): `base` may be the start of the
    /// other direction's.
    cut: bool,
}

/// Longest port name WinMM gives, in UTF-16 units (`MAXPNAMELEN` less its terminating zero).
const WINMM_NAME_MAX: usize = 31;

fn device_base(name: &str) -> DeviceBase<'_> {
    let (mut number, mut cut) = (1, false);
    let mut s = name.trim();
    // A number the port list added to a repeated name: "Keys (2)".
    if let Some((head, n)) = s.strip_suffix(')').and_then(|r| r.rsplit_once(" ("))
        && n.parse::<usize>().is_ok_and(|n| n >= 2)
    {
        s = head.trim_end();
    }
    // WinMM's further ports of a device: "MIDIIN2 (Model 12)", "MIDIOUT2 (Model 12)".
    for prefix in ["MIDIIN", "MIDIOUT"] {
        if let Some(rest) = s.strip_prefix(prefix)
            && let Some((n, inner)) = rest.split_once(" (")
            && n.bytes().all(|b| b.is_ascii_digit())
            && let Some((inner, inner_cut)) =
                inner.strip_suffix(')').map(|i| (i, false)).or_else(|| (s.encode_utf16().count() == WINMM_NAME_MAX).then_some((inner, true)))
        {
            s = inner.trim();
            number = n.parse().unwrap_or(1);
            cut = inner_cut;
        }
    }
    // ALSA: "Client:Port name 28:0" without the address, then without a client name the port
    // repeats.
    if let Some((head, tail)) = s.rsplit_once(' ')
        && let Some((client, port)) = tail.split_once(':')
        && !client.is_empty()
        && !port.is_empty()
        && client.bytes().chain(port.bytes()).all(|b| b.is_ascii_digit())
    {
        s = head.trim_end();
    }
    if let Some((client, port)) = s.split_once(':')
        && !client.trim().is_empty()
        && port.trim_start().starts_with(client.trim())
    {
        s = port.trim();
    }
    DeviceBase { base: s, number, cut }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_output_round_trips_through_the_edit_flags_and_names_every_bad_value() {
        let mut edit = EditState::default();
        let keys = MidiOutput { device: "UM-ONE: port 1", channel: 9 };
        MidiOutput::store(&mut edit, TrackId(12), Some(keys));
        MidiOutput::store(&mut edit, TrackId(2), Some(MidiOutput { device: "Pad", channel: 0 }));
        assert_eq!(MidiOutput::of(&edit, TrackId(12)), Some(keys));
        // Track 1's flag is not track 12's, though one key is a prefix of the other.
        assert_eq!(MidiOutput::of(&edit, TrackId(1)), None);
        let mut ids: Vec<_> = MidiOutput::all(&edit).map(|(id, _)| id.0).collect();
        ids.sort_unstable();
        assert_eq!(ids, [2, 12]);
        MidiOutput::store(&mut edit, TrackId(12), None);
        assert_eq!(MidiOutput::of(&edit, TrackId(12)), None);
        assert_eq!(MidiOutput::parse(&keys.route()["MIDI:".len()..]), Ok(keys));
        assert_eq!(MidiOutput::parse("2: DIN 1 "), Ok(MidiOutput { device: "DIN 1", channel: 1 }), "spaces around the port name go");
        for bad in ["0:Pad", "17:Pad", "*:Pad", "x:Pad", "1:", "1:*", "Pad", "1: ", "1: * "] {
            assert!(MidiOutput::parse(bad).is_err(), "{bad}");
        }
    }

    /// The audio callback looks up a track's output every block while it plays live input, so the
    /// lookup must not allocate, also for a value it cannot read. Its error only borrows from the
    /// value (a `Copy` type owns no heap memory); `parse` builds the message where one is shown.
    #[test]
    fn reading_a_malformed_output_flag_borrows_its_error_and_the_lookup_skips_it() {
        fn owns_nothing<T: Copy>(_: T) {}
        let mut edit = EditState::default();
        for (track, bad, error) in [
            (1, "17:SYN", MidiOutputError::Channel("17")),
            (2, "SYN", MidiOutputError::Form("SYN")),
            (3, "1: ", MidiOutputError::Device("")),
            (4, "2:*", MidiOutputError::Device("*")),
        ] {
            let read = MidiOutput::read(bad);
            assert_eq!(read, Err(error), "{bad}");
            owns_nothing(read);
            assert_eq!(MidiOutput::parse(bad), Err(error.to_string()), "{bad}");
            edit.flags.insert(format!("midi.out.{track}={bad}"));
        }
        edit.flags.insert("midi.out.5=3:SYN".to_owned());
        assert_eq!((1..=4).filter_map(|t| MidiOutput::of(&edit, TrackId(t))).count(), 0);
        assert_eq!(MidiOutput::of(&edit, TrackId(5)), Some(MidiOutput { device: "SYN", channel: 2 }));
        assert!(MidiOutput::parse("17:SYN").unwrap_err().contains("is not 1-16"));
    }

    #[test]
    fn an_input_and_an_output_are_one_device_when_their_names_say_so() {
        // CoreMIDI, WinMM: one name both ways.
        assert!(same_midi_device("IAC Driver Bus 1", "IAC Driver Bus 1"));
        assert!(same_midi_device("SYN", "SYN"));
        // The numbers the lists add to a repeated name need not match.
        assert!(same_midi_device("Keys (2)", "Keys"));
        assert!(same_midi_device("Keys", "Keys (3)"));
        // WinMM's further ports of a device keep their number: the plain name is the first port.
        assert!(same_midi_device("MIDIIN2 (Model 12)", "MIDIOUT2 (Model 12)"));
        assert!(same_midi_device("MIDIIN2 (Model 12) (2)", "MIDIOUT2 (Model 12)"));
        assert!(!same_midi_device("Model 12", "MIDIOUT2 (Model 12)"));
        assert!(!same_midi_device("MIDIIN3 (Model 12)", "Model 12"));
        assert!(!same_midi_device("MIDIIN2 (Model 12)", "MIDIOUT3 (Model 12)"));
        assert!(!same_midi_device("MIDIIN2 (Model 12)", "MIDIOUT2 (Model 24)"));
        // WinMM cuts names at 31 characters: the cut one is the start of the other.
        assert!(same_midi_device("MIDIIN2 (Focusrite Scarlett 18i", "MIDIOUT2 (Focusrite Scarlett 18"));
        assert!(!same_midi_device("MIDIIN2 (Focusrite Scarlett 18i", "MIDIOUT3 (Focusrite Scarlett 18"));
        assert!(!same_midi_device("MIDIIN2 (Focusrite Scarlett 18i", "MIDIOUT2 (Focusrite Clarett 8Pr"));
        assert!(!same_midi_device("MIDIIN2 (Focus", "MIDIOUT2 (Focusrite Scarlett 18"), "only a name of 31 is cut");
        // ALSA's client and address.
        assert!(same_midi_device("UM-ONE MIDI 1", "UM-ONE:UM-ONE MIDI 1 20:0"));
        assert!(same_midi_device("Midi Through", "Midi Through:Midi Through Port-0 14:0"));
        // ALSA's loopback ports keep their numbers.
        assert!(same_midi_device("Midi Through 0", "Midi Through 0"));
        assert!(same_midi_device("Midi Through 1", "Midi Through:Midi Through Port-1 14:1"));
        assert!(!same_midi_device("Midi Through 1", "Midi Through 0"));
        assert!(!same_midi_device("Midi Through 0", "Midi Through:Midi Through Port-1 14:1"));
        assert!(!same_midi_device("Midi Through 0", "Midi Throughput"));
        // Different devices never are, nor the MIDI Keyboard window.
        assert!(!same_midi_device("KB", "SYN"));
        assert!(!same_midi_device("IAC Driver Bus 1", "IAC Driver Bus 2"));
        assert!(!same_midi_device("MIDI Keyboard window", "SYN"));
        assert!(!same_midi_device("", ""));
    }
}
