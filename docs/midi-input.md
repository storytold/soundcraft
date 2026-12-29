# MIDI input: playing and recording a keyboard

SoundCraft plays MIDI keyboards and pads through its instruments and records what is played into
MIDI clips.

**Where it works.** Linux (ALSA sequencer), macOS (CoreMIDI) and Windows (WinMM).
See [MIDI input verification](#midi-input-verification) for which paths were tested.
There is no MIDI input on FreeBSD or in the web version. To play external synths from MIDI
and instrument tracks, see [midi-output.md](midi-output.md). MIDI Thru to external gear, MIDI
clock, and loop or merge recording are not there yet (see [gaps.md](gaps.md), G-02).

## 1. Switch a device on

Plug the device in. SoundCraft opens every MIDI input it finds, and looks for new ones every two
seconds, so there is usually nothing to do.

To see the devices, or to switch one off, open **Setup › Playback Engine…** and go to the
**MIDI inputs** section at the bottom. **Setup › MIDI › MIDI Input Devices…** opens the same
window.

- Each device has a checkbox with its name. Untick it and SoundCraft stops listening to that device.
  On Linux the ports SoundCraft itself makes to send MIDI out are not listed: listening to them
  would bring back everything SoundCraft sends.
- Next to it is the state: *connected*, *off*, or *could not be opened*.
- **Test** shows the last message that arrived from the device, to check that a keyboard gets
  through. Press a key and it reads, for example, *note C3 on, velocity 100, channel 1*. A SysEx
  message (a patch dump) reads *System Exclusive (SysEx)*.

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

## 4. Record

Record-enable one or more MIDI or instrument tracks and record as usual: **Record** arms the
transport (Record Ready: the button flashes and nothing moves), then **Play** or Space starts the
pass; Record again or Stop disarms. F12 or Cmd+Space (Ctrl+Space on Windows and Linux) record at
once. No audio input is needed for a pass that records MIDI only.

**Wait for Note** (the first button of the Transport window's MIDI controls, View › Transport ›
MIDI Controls, and the note key beside Count Off in the toolbar) makes the pass wait for you:
with it on, Record (or F12, Cmd+Space / Ctrl+Space) arms the transport and Record, Play and Wait
for Note flash; the first MIDI event you play starts the pass, and that event is recorded at
the start point (the insertion point, or the start of the punch or loop range). Don't press
Play: Play still starts the pass at once.

- What starts it: a note, a controller, pitch bend, aftertouch or a program change from a
  device and channel that a record-enabled MIDI or instrument track listens to, of a kind the
  MIDI Input Filter records. A key release (left over from before Record) does not start it.
- A key or chord that starts the pass goes on sounding until you let it go, and so do a pitch
  bend, mod wheel or expression value held at that moment.
- The pre-roll is not played: the pass starts with the note. A loop pass waits for its first
  round only.
- Audio tracks recorded in the same pass keep their timing with the note: their takes start
  where the audio input began, a moment after the note. In a loop pass each round's audio sits
  where it was played in the loop, and the first round opens with that moment as silence;
  nothing from before the note is kept.
- It cannot be on with Count Off: switching one on switches the other off.
- Stop or Record again cancels the wait; nothing is recorded. A dialog that opens (New Session,
  Open, a question about unsaved changes, any other window that needs an answer) and a session
  being opened end Record Ready too, so no note starts a pass behind them.
- With only audio tracks record-enabled there is nothing to wait for: Record arms as usual and
  the status line says so. With no connected device that a record-enabled track listens to,
  Record says so instead of waiting, and a wait whose device is unplugged is cancelled with a
  message. The same goes for a MIDI Input Filter that leaves no kind of message to wait for:
  Record says to change the filter, and a wait is cancelled when the filter is changed to that.
- With **Setup › Preferences › MIDI › Use F11 for Wait for Note** on, F11 switches it (on a
  Mac, free F11 from Show Desktop in System Settings first). Scripts use
  `options.wait_for_note`; while waiting, `transport.status` reports `waiting_for_note` and the start point as its `position`.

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
A finished part of a long take that the session uses (linked into it while the take went on)
stays on disk, as after Stop, and a file that can't be deleted is named on the status bar. With
**Options › Destructive Record** on, the key is refused: recording goes on, the status bar says
why, and the take is kept when you stop. While only playing the key is Stop, and while stopped it
does nothing.

Each event goes where the player heard the music when it arrived. The audio engine renders ahead of
what comes out of the speakers by the output latency the audio driver reports with each buffer (the
buffer plus the device's own output delay), and that is taken off, so a take played in time with
the click lands on the beat at any buffer size. A key played before the first sound of a pass from
stop goes to the start of the pass, also when it is pressed after **Record** while the audio engine is
still starting or the audio input is still being opened; in loop recording, a key heard just before the loop went round
belongs to that round. Without a reported output latency, the position the engine was rendering is
used. That includes WASAPI on Windows: the figure it gives (through cpal) counts the stream latency
twice and was not the same from one launch to the next, so it is not taken, and MIDI recorded over
WASAPI stays where it was rendered, as before. The same goes for a host that can't be identified
(the output device does not say which audio system it belongs to). What the instrument plays live
is not delayed by this. An audio callback that runs late takes what arrived meanwhile as that much
older, so it can place it up to its lateness early, but never before what was played ahead of it:
the take keeps the order things were played in.

While the pass records, each of those tracks shows a record clip that grows with the playhead,
with the notes played so far drawn in it as the take will hold them; a key still held reaches the
playhead. In Loop Record, or when recording starts while a loop plays, the clip runs from where
recording started (or from the start of the loop after a pre-roll) to the playhead in the first
round and covers the whole loop once it has gone round, with the notes of every round. With Input
Quantize on, the notes show where they were played and go to the grid when the pass ends. In Blocks view the clip is drawn without its notes, as other
clips are there; another track view shows them. Nothing is in the session until the pass stops.

System Exclusive (SysEx) messages are recorded too: a patch dump, a GM/GS/XG reset or a SysEx
parameter change sent during the pass goes into the clip at the place it began, with its bytes
as they came. A long message takes time to arrive (a 4 KiB dump over a 5-pin MIDI cable about
1.3 s): it is placed where the player heard the music when its first byte arrived, not when its
last one did, as in Pro Tools, where a dump recorded with Wait for Note starts at the insertion
point (Reference Guide p.1057). In loop recording that is in the round it began in. On macOS
(CoreMIDI) and Linux (ALSA) the MIDI library hands a message that arrives in several parts over
only once it is whole, so there such a message is placed where its last part arrived; Windows
hands over each part as it comes. A SysEx message has no channel, so a track
takes the SysEx of the device its input listens to (of every device when the input is *All*),
whatever channel it is set to. A pass that received only SysEx still makes a clip. As in Pro Tools, only what arrives while recording is
recorded: SysEx sent while the transport is stopped is not kept. A message longer than one
delivery (Windows hands SysEx over 1 KiB at a time) is put together again. Sending recorded SysEx
back to an instrument or device on playback is not there yet.

**Setup › MIDI › MIDI Input Filter…** keeps kinds of messages (for example aftertouch, or System
Exclusive) out of recordings. Choose **All** to record every recordable kind, **Only** to record only the checked
kinds, or **All Except** to record every recordable kind except those checked. The choice is saved
with the session. Real-time messages are not recorded, so their filter setting does not
change a take. To record a SysEx dump alone, as in Pro Tools, choose **Only** and check System
Exclusive. A filter change during recording applies to the next pass,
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

A SysEx message that cannot be recorded whole is left out of the take, and the status line says
so: one that is broken (cut off by another message from the device; clock and other real-time
messages inside it are fine), one begun again before it ended, one still unfinished when the
pass stops or its device is disconnected, one that arrives while the queue to the audio engine or
the one back to the take is full, and one that would take the pass past 16 MiB of SysEx (counting
messages still coming in) or past 64,000 SysEx messages.
Notes are not affected.

## For agents

`ui.inspect` reports `midi_inputs` (name, enabled, open), `midi_events` (messages received so
far; each delivery of a SysEx message counts, so the number keeps moving during a long dump) and
`midi_events_dropped`. See [control-protocol.md](control-protocol.md).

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
