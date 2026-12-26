# MIDI input: playing and recording a keyboard

SoundCraft plays MIDI keyboards and pads through its instruments and records what is played into
MIDI clips.

**Where it works.** Linux (ALSA sequencer), macOS (CoreMIDI) and Windows (WinMM).
See [MIDI input verification](#midi-input-verification) for which paths were tested.
There is no MIDI input on FreeBSD or in the web version. MIDI output, MIDI clock, and loop
or merge recording are not there yet (see [gaps.md](gaps.md), G-02).

## 1. Switch a device on

Plug the device in. SoundCraft opens every MIDI input it finds, and looks for new ones every two
seconds, so there is usually nothing to do.

To see the devices, or to switch one off, open **Setup › Playback Engine…** and go to the
**MIDI inputs** section at the bottom. **Setup › MIDI › MIDI Input Devices…** opens the same
window.

- Each device has a checkbox with its name. Untick it and SoundCraft stops listening to that device.
- Next to it is the state: *connected*, *off*, or *could not be opened*.
- **Test** shows the last message that arrived from the device, to check that a keyboard gets
  through. Press a key and it reads, for example, *note C3 on, velocity 100, channel 1*.

On Windows many MIDI drivers let only one program use a device at a time. While SoundCraft has
a device open, another program may not be able to use it: untick the device here to give it up.

The switches are app preferences: they are kept on this computer, for every session, and a
device that was switched off stays off the next time it is plugged in. They are not part of the
session file.

## 2. Choose what a track listens to

A MIDI or instrument track listens to **all devices on all channels** until told otherwise; its
input selector reads *All MIDI*.

Click the track's input selector (in the Mix window, or the I/O column of the Edit window) to
choose one device, one channel (1–16), or both. A device the track listens to stays in the list
while it is unplugged, marked *not connected*.

Scripts and agents set the same thing with the `track.input` command. The input is written
`MIDI:<channel>:<device>`, with `*` for all:

| Input | The track listens to |
|---|---|
| `none` or `MIDI:*:*` | every device, every channel |
| `MIDI:10:*` | channel 10 of every device |
| `MIDI:*:Launchkey MK3 MIDI 1` | every channel of that device |
| `MIDI:1:Launchkey MK3 MIDI 1` | channel 1 of that device |

```json
{"command": "track.input", "params": {"tracks": [3], "input": "MIDI:10:Drum Pad"}}
```

The device name is the one shown in Setup › Playback Engine. A channel outside 1–16 means every
channel. An audio input or a bus is refused on these tracks, and they keep the input they had. To
hear a hardware synth, put the audio input it is plugged into on an audio track and switch that
track's input monitor on.

## 3. Play

Record-enable the track (its **R** button) or switch its input monitor on. The keyboard now plays
the track's instrument, with the transport stopped or running.

- Notes, the sustain pedal, the other controllers, pitch bend, aftertouch and program changes
  reach the instrument.
- Several devices or channels can play one track. A note held on two of them sounds until both
  let go, and each has its own sustain pedal.
- Taking the track out of record, or switching its monitor off, ends the notes that are held.

Without a keyboard, **Window › MIDI Keyboard** plays the same way: click and hold a key, or slide
across the keys. It counts as a MIDI device called *MIDI Keyboard* while it is open, so the
instrument is heard and a record pass takes what it plays even when no device is connected.
Closing the window ends the notes it holds. A device whose own port is called *MIDI Keyboard*
stays a separate input; the track input menu then lists the window as *MIDI Keyboard window*.

The window also plays from the computer keyboard while its **Computer Keyboard** switch is on (it
is off at first, so opening the window changes no shortcut; **Shift+K** opens and closes the window).
The switch is lit while it is on; while it is off the window says "Computer Keyboard off: keys go to shortcuts" and the
letters are not drawn on the keys.

- **A W S E D F T G Y H U J K** play one octave, from its C (A) to the next C (K): A is C, T is
  F#/Gb. The letters are shown on the keys they play.
- **Z** and **X** move that octave down and up, from C-2 to C8 (C3, middle C, when the window
  first opens). **C** and **V** lower and raise the velocity, 1 to 127, in steps of 10. The window
  shows the octave and velocity.
- The window draws four octaves, starting an octave below the one the letters play (C2 to B5 at
  first), and moves them with Z and X, so the lettered keys are always in view. At the top it shows
  C6 to G8, the highest MIDI note: at C8 the keys above G8 (H, U, J, K) play nothing.
- A note sounds while its key is held and ends when it comes up. A pitch also held by a click on
  the window's keys sounds until both let go. Keys are read by their position, so the layout is the
  same on any keyboard.
- While the switch is on, these keys play instead of running their single-key shortcuts (T's Zoom
  In, and the Commands Keyboard Focus keys among them, such as Z for Undo); keys with Cmd, Ctrl, Alt or Shift, and every other key (Space,
  Return), still run theirs. Switch it off to give the letters back to the shortcuts. The keys play
  from the main window: in the separate Mix or Video window the letters keep their shortcuts.
- Held notes end when the switch goes off, the window closes, a text field or dialog takes the
  keyboard, or SoundCraft loses focus. A key held with the mouse also ends when SoundCraft loses
  focus, and the rest of that press plays nothing.
- Screen readers announce the octave and velocity line when Z, X, C or V change it.
- Without the GUI, `midi.keyboard_computer_keys` does what the switch, Z/X and C/V do:
  `{"value": true}` switches the computer keys on, `{"octave": 72}` makes A play C4 (a C, 0 to
  120), `{"velocity": 80}` sets the velocity (1 to 127); with none of them it toggles the switch.
  It replies with the switch, octave and velocity.
- While stopped a key also step-enters its note into the selected MIDI clip at the
  insertion point, as a click does. Keys held together go in as a chord, and the insertion point
  moves on when the last one comes up.

## 4. Record

Record-enable one or more MIDI or instrument tracks and record as usual (**Record**, then
**Play**). No audio input is needed for a pass that records MIDI only.

When the pass stops, each track that was record-enabled and active when it started gets a MIDI
clip with what its input received: notes with their velocities, controllers, pitch bend, aftertouch and
program changes. What a pass records is settled when it starts: a track put in record while it
runs is recorded from the next pass, and one taken out of record keeps what it recorded. A track
that received nothing gets no clip. The clip covers the pass, the punch range, or the loop. A punch
stopped before its end (Stop, or Record pressed again) replaces only up to the stop: the notes after
it stay, and a key held at the stop ends there. A key
pressed before a punch range (during the pre-roll) and still held when it starts is recorded
from the start of the range.
One **Undo** removes the take. To throw a take away while it records, press **Cmd+.** (**Ctrl+.**
on Windows and Linux): the transport stops and nothing is kept, in loop record every pass of it.
With **Options › Destructive Record** on, the key is refused: recording goes on, the status bar
says why, and the take is kept when you stop.

Each event goes where the player heard the music when it arrived. The audio engine renders ahead of
what comes out of the speakers by the output latency the audio driver reports with each buffer (the
buffer plus the device's own output delay), and that is taken off, so a take played in time with
the click lands on the beat at any buffer size. A key played before the first sound of a pass from
stop goes to the start of the pass; in loop recording, a key heard just before the loop went round
belongs to that round. Without a reported output latency, the position the engine was rendering is
used. That includes WASAPI on Windows: the figure it gives (through cpal) counts the stream latency
twice and was not the same from one launch to the next, so it is not taken, and MIDI recorded over
WASAPI stays where it was rendered, as before. What the instrument plays live is not delayed by
this. An audio callback that runs late takes what arrived meanwhile as that much older, so it can
place it up to its lateness early, but never before what was played ahead of it: the take keeps the
order things were played in.

While the pass records, each of those tracks shows a record clip that grows with the playhead,
with the notes played so far drawn in it as the take will hold them; a key still held reaches the
playhead. In Loop Record, or when recording starts while a loop plays, the clip runs from where
recording started (or from the start of the loop after a pre-roll) to the playhead in the first
round and covers the whole loop once it has gone round, with the notes of every round. With Input
Quantize on, the notes show where they were played and go to the grid when the pass ends. In Blocks view the clip is drawn without its notes, as other
clips are there; another track view shows them. Nothing is in the session until the pass stops.

**Setup › MIDI › MIDI Input Filter…** keeps kinds of messages (for example aftertouch) out of
recordings. Choose **All** to record every recordable kind, **Only** to record only the checked
kinds, or **All Except** to record every recordable kind except those checked. The choice is saved
with the session. System Exclusive and real-time messages are not currently recorded, so their
filter settings do not change a take. A filter change during recording applies to the next pass,
so it cannot remove notes already played in this one.
Opening the dialog and cancelling it leaves the current filter unchanged. MIDI Thru continues to
play incoming messages independently of this recording filter.

With **Input Quantize** on, the notes of a take go to the nearest line of its grid when the pass ends,
or part of the way when its strength is under 100. The grid counts from the start of the session,
wherever the recording starts. Controllers stay where they were played, and so do a key held into the
recording and a note that would leave the clip. Repeats of one pitch played one after another stay
apart: when several would go to the same line only the nearest does, and a note ends by the time the
next one starts. Notes of one pitch that sounded together may still share a line. **Event › MIDI
Operations › Restore Performance…** puts the notes of the take back as they were played; do that
before you trim or split the clip or record over part of it. As with any clip that keeps its
performance, Duplicate and Repeat refuse a selection that covers only part of it, and Heal Separation
doesn't join its pieces again.

Switch it with the **Input Quantize** key in the Edit toolbar. The grid under the key opens the
settings: Grid, Strength and Swing. Where the window is too narrow for the key it only shows while
Input Quantize is on, after the transport buttons; **Event › MIDI Operations › Input Quantize…** opens the same settings
anywhere. Scripts and agents use
`event.input_quantize {"enabled": true, "grid": "1/16", "strength": 100, "swing": 0}`. The settings
are saved with the session, and a change during recording applies to the next pass.

## If something is lost

The path from a device to the engine has a fixed size. From all MIDI inputs together it plays about
24 messages a millisecond without a gap at 48 kHz with a buffer of 512 to 2048 samples, about 15
with 3072, fewer with a larger one, and more with 256 or less. A short burst above that is played
late, by up to about a tenth of a second, as long as no more than about 1,000 messages arrive
during one buffer and no more than about 2,000 are waiting at once. Input that stays above that
rate fills the waiting list in the end. When either limit is passed, SoundCraft drops the excess
and then ends every note that device is holding, so nothing is left sounding. Press the keys again
to go on. The same happens when a device is unplugged with keys down. When a device in use is
unplugged, the status line names it and says the notes held on it were released; when it is plugged
in again, the status line says so. Switching a device off in Setup › Playback Engine says nothing.
The exception is a problem with an audio device (a recording that stopped, a device to reconnect,
an input that didn't open): while the status line still shows it, that line stays and the MIDI news
goes only to the log, whichever device the news is about. This keeps what to do about the audio on
screen, for example when an audio interface with MIDI ports is unplugged. The hold ends when
anything else is said, and with Play, Record, Apply or Reconnect audio device. A disk problem
doesn't hold the line.

If that happens during a record pass, the status line says the take is incomplete, and the notes
that were held end at that point in the clip. The status line also says so when the audio engine
did not answer at the end of the pass (an audio device that stopped): the last notes played may
then be missing, and a new pass that records MIDI does not start until the audio engine answers. The MIDI inputs section of Setup › Playback Engine
shows how many messages were dropped.

## For agents

`ui.inspect` reports `midi_inputs` (name, enabled, open), `midi_events` (messages received so far)
and `midi_events_dropped`. See [control-protocol.md](control-protocol.md).

`setup.midi_input_devices {"enable": [names], "disable": [names]}` switches devices as the
checkboxes do; the reply lists each device's `name`, `enabled` and `open`.

## MIDI input verification

- Linux: live play was checked with an Akai MPK mini 3; recording used a virtual input.
- The original macOS timing reproducer in
  [#1893](https://github.com/storytold/soundcraft/issues/1893#current-behaviour) lists a CoreMIDI
  virtual source for MIDI input and a Fireface UFX hardware loopback for audio.
  [#1994](https://github.com/storytold/soundcraft/pull/1994#platforms) reports the macOS
  loopback follow-up without naming its MIDI source, and explicitly names teVirtualMIDI
  for the Windows runs. Physical controller results in
  [#1475](https://github.com/storytold/soundcraft/issues/1475) were reported on candidate builds.
- **2026-12-14, macOS 27.2.1 (Apple silicon):** native desktop build of
  [`54ea9b82`](https://github.com/storytold/soundcraft/commit/54ea9b8283bc3ddcc6136bcdfc749b9b648cdb4d).
  Audio output was Dolby Audio Bridge at 48 kHz and 512 frames. A virtual CoreMIDI source sent
  nine MIDI 1.0 messages to an instrument track set to channel 1: three note-on/off pairs,
  CC1, and a channel-2 note-on/off pair as a control. SoundCraft reported nine messages
  received and zero dropped. The take and its MIDI export kept only notes 60, 64 and 67,
  their velocities (96, 84 and 72), their note-offs, and CC1 value 50. A disarmed track
  recorded nothing. After disconnecting the source, disarming the track and reopening the
  session, the saved clip drove the built-in subtractive synth during transport playback.
  The Mix meter showed signal only with the clip unmuted; a separate offline bounce was
  silent when muted and non-silent when unmuted.

This macOS check verifies record, save, reopen and playback through a virtual input. It does
not retest a physical controller, drivers, or Windows playback on the same revision. The
[alpha gate](roadmap.md#alpha-gate) remains open.
