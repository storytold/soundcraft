# MIDI input: playing and recording a keyboard

SoundCraft plays MIDI keyboards and pads through its instruments and records what is played into
MIDI clips.

**Where it works.** Linux (ALSA sequencer), macOS (CoreMIDI) and Windows (WinMM).
See [MIDI input verification](#midi-input-verification) for which paths were tested.
There is no MIDI input on FreeBSD or in the web version. To play external synths from MIDI
and instrument tracks, see [midi-output.md](midi-output.md). MIDI Thru to external gear, MIDI
clock and MTC out remain open (see [gaps.md](gaps.md), G-02). See [Loop and merge recording](#5-loop-and-merge-recording) for the record modes.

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

One kind of port is left out of "all": the one a keyboard has for controlling a DAW, known by the
word *Mackie*, *HUI* or *MCU* in its name (`Oxygen Pro Mini Mackie/HUI`). Its faders, knobs and
buttons are sent as notes and controllers with another meaning, which would sound on the instrument
and end up in the recording. Choose the port on a track to hear or record it there.

Click the track's input selector (in the Mix window, or the I/O column of the Edit window) to
choose one device, one channel (1–16), or both. A device the track listens to stays in the list
while it is unplugged, marked *not connected*.

Scripts and agents set the same thing with the `track.input` command. The input is written
`MIDI:<channel>:<device>`, with `*` for all:

| Input | The track listens to |
|---|---|
| `none` or `MIDI:*:*` | every device but control ports, every channel |
| `MIDI:10:*` | channel 10 of every device but control ports |
| `MIDI:*:Launchkey MK3 MIDI 1` | every channel of that device |
| `MIDI:1:Launchkey MK3 MIDI 1` | channel 1 of that device |

```json
{"command": "track.input", "params": {"tracks": [3], "input": "MIDI:10:Drum Pad"}}
```

The device name is the one shown in Setup › Playback Engine. The channel must be 1-16 or `*`;
a malformed MIDI input is refused and leaves the track unchanged. An audio input or a bus is
refused on these tracks, and they keep the input they had. To hear a hardware synth, put the audio
input it is plugged into on an audio track and switch that track's input monitor on.

## 3. Play

Record-enable the track (its **R** button) or switch its input monitor on. The keyboard now plays
the track's instrument, with the transport stopped or running.

- Notes, the sustain pedal, the other controllers, pitch bend, aftertouch and program changes
  reach the instrument.
- Several devices or channels can play one track. A note held on two of them sounds until both
  let go, and each has its own sustain pedal.
- Taking the track out of record, or switching its monitor off, ends the notes that are held.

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
**Edit › Undo MIDI Recording** removes a MIDI-only take. A pass that also recorded audio is one
**Undo Record** step for both. To throw a take away while it records, press **Cmd+.** (**Ctrl+.**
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
still starting or the audio input is still being opened. When SoundCraft first has to read the session's
files from a slow disk for more than a tenth of a second, what is played up to the end of that read stays
out of the take, as it does for audio. In loop recording, a key heard just before the loop went round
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

## 5. Loop and merge recording

What a pass does with the MIDI already on a track depends on the record mode.

| Mode | What the pass does |
|---|---|
| **MIDI Merge** off (Replace) | What was played replaces what the pass covers: one clip over the punch range or the pass. |
| **MIDI Merge** on | What was played is merged into the MIDI clips already there. They keep their place and length; new clips are made only for the parts of the range no clip covers. A note that runs on past the end of its clip (for example from a new clip into the next existing one) is stored whole, but playback and MIDI export end every note at its clip's end, so its tail is not heard yet; letting a note sound past its clip's end is a separate change. |
| **Loop Playback** on, Loop Record off, only MIDI tracks record-enabled | Record (from stop) loops the selection, after the pre-roll. With MIDI Merge each round is merged into what the rounds before it recorded, so you can play the hi-hats in one round and the kick in the next. Without it the last round in which you played something replaces the others; a round in which nothing was played changes nothing, and a round cut short by Stop (the first one too, when you stop before the loop goes round) replaces only up to where it stopped. |
| **Loop Playback** on with an audio track record-enabled | The pass runs in a line, as audio recording does. |
| Record pressed while a loop plays (punch-in) | The pass records as a normal pass over the loop, merged or replacing as **MIDI Merge** says, even with Loop Record on: a loop that is already playing does not turn the pass into a Loop Record pass. Its first round starts at the punch-in point, so with Replace that round leaves what lies before the punch-in point; a later round covers the whole loop and, with Replace, may replace it. |
| **Loop Record** | Every round of the loop in which a track received new material (a key pressed, a controller moved or a SysEx message received; a sustain-type pedal let go or a lone key release is not) is a take of its own, the length of the loop. The first replaces what the loop covers on the track's playlist; each further one goes on a new playlist named after the track (*Keys.02*, *Keys.03*…), which becomes the track's. Earlier takes stay on their playlists. MIDI Merge has no effect, and its button in the Transport window is dimmed. A last round cut short by Stop is kept when something was played in it. |

- While **Options › Loop Record** is on, the Record buttons (Edit window toolbar and Transport
  window) show a loop symbol and their tooltip says *Loop Record mode*: when
  stopped with a selection that loops (an insertion point, or a selection too short to loop, is
  recorded as a punch or in a line, where **MIDI Merge** applies), and during a pass started in
  Loop Record mode. While playing, and during a punch-in pass, they show the normal mode and
  **MIDI Merge** is not dimmed.
- The **MIDI Merge** button's tooltip says what Merge and Replace do and that a right-click
  chooses the release mode.
- **MIDI Merge** can be switched during a pass. Each round (the whole pass, when it does not
  loop) follows the button as it is at the end of that round.
- A key held over the loop point belongs to the round it was pressed in. In Loop Record it also
  sounds from the start of the next round's take, but a round with only that held key and
  nothing new played makes no take.
- A note played over a note of the same key and channel already on the track ends the earlier
  of the two where the later starts.
- **Edit-locked clips** are not written into: what is played over one goes into a new clip laid
  over it.

**MIDI Merge Release Mode** decides how controllers recorded with MIDI Merge replace the values
already there. It applies to control changes (the sustain pedal, the mod wheel…), pitch bend and
channel aftertouch; program changes and polyphonic aftertouch are merged as they are. Set it in
**Setup › Preferences › MIDI**, or right-click the **MIDI Merge** button in the Transport window
(View › Transport › MIDI Controls), also while it is dimmed in Loop Record. The **⏷** button next to
MIDI Merge opens the same menu from the keyboard (Tab to it, then Enter), so the mode can be chosen
without a mouse. The mode is kept on this computer, not in the session. The mode set when a pass
stops applies to the whole pass, also to the rounds recorded before it was changed.

| Release mode | Old values of a controller you move give way… |
|---|---|
| **Latch Until Next Event** (default) | from its first to its last new value; after that the old values play on. |
| **Latch** | from its first new value until the pass stops: the last value holds. In a loop it goes on over the later rounds. |

One **Undo** (**Undo MIDI Recording**) takes back the whole pass: every take, playlist and
merged note.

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

The record modes are commands: `options.midi_merge {value?: bool}`, `options.loop_record
{value?: bool}` and `options.loop_playback {value?: bool}` (stored in the session), and
`ui.midi_merge_release {mode?: "latch" | "latch_until_next_event"}` (an app preference; without
`mode` it reports the current one).

## MIDI input verification

- Loop and merge recording were checked on macOS and Windows with a scripted virtual source
  and type-checked on Linux.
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
- **2026-12-26, macOS 27.3.1 (M1 Pro), physical keyboard:** an M-Audio Oxygen Pro Mini over USB,
  played by a person. The build was
  [`96cca70d7`](https://github.com/lybekkc/soundcraft/commit/96cca70d7) of a fork: `main` at
  `5b9d233e1` with 31 commits on top, most of them open pull requests that day: changes to the
  playback engine, to built-in effects and the subtractive synth (`crates/dsp`), and to editing,
  file and session code (`crates/engine`). Audio output was the MacBook Pro speakers at 48 kHz and
  512 frames, on a machine under heavy load. Keys and pitch bend played the built-in subtractive
  synth live. A 35 s take with a one-bar countoff held 162 notes, each with its note-off and none
  doubled, at 40 different velocities from 1 to 127, along with the pitch bend and modulation. The
  eight pads were recorded in another take, at velocities 6 to 127. SoundCraft reported no dropped
  messages in the session (more than 12,000 received). After saving, the session opened in a new
  process gave a MIDI export with the same events, and an offline bounce of it was not silent. With
  a note held, pulling the USB cable ended the note; the keyboard was open again about 4 s after the
  status line reported it gone, and played without a restart. Not checked: how close the recorded
  times are to what was played, the latency, and the saved clip played by the transport.
  Two things came up. The keyboard's second port (`Oxygen Pro Mini Mackie/HUI`) was heard as a
  musical one, so its faders ended up in the take
  ([#4089](https://github.com/storytold/soundcraft/pull/4089)). And once, after the knobs had been
  turned, notes went on sounding; it did not happen again with the same steps, and the cause was not
  found (the keyboard has an arpeggiator with a latch of its own).

The macOS check of 2026-12-14 verifies record, save, reopen and playback through a virtual input, and
the one of 2026-12-26 a physical keyboard on a build that is not `main`. Neither covers Windows. The
[alpha gate](roadmap.md#alpha-gate) remains open.
