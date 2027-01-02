# MIDI input: playing and recording a keyboard

SoundCraft plays MIDI keyboards and pads through its instruments and records what is played into
MIDI clips.

**Where it works.** Linux (ALSA sequencer), macOS (CoreMIDI) and Windows (WinMM).
See [MIDI input verification](#midi-input-verification) for which paths were tested;
MIDI Learn has also been tried with devices on Windows.
There is no MIDI input on FreeBSD or in the web version. To play external synths from MIDI
and instrument tracks, or live from a keyboard (MIDI Thru), see [midi-output.md](midi-output.md).
MIDI clock and loop or merge recording are not there yet (see [gaps.md](gaps.md), G-02).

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
  message (a patch dump) reads *System Exclusive (SysEx)*; on Windows SysEx is not received for
  now (see below).

On Windows many MIDI drivers let only one program use a device at a time. While SoundCraft has
a device open, another program may not be able to use it: untick the device here to give it up.

The switches are app preferences: they are kept on this computer, for every session, and a
device that was switched off stays off the next time it is plugged in. They are not part of the
session file.

Devices are listed by the names the system gives them. On macOS, **Setup › MIDI › MIDI Studio…**
opens Audio MIDI Setup: in its MIDI Studio window (**Window › Show MIDI Studio** if it is not
showing) you can add the instruments connected to a MIDI interface and name them. SoundCraft
lists each port by the name macOS reports for it (its display name, which reflects that setup).
Windows and Linux have no such app, and SoundCraft has
no MIDI Studio window of its own yet: there the menu item says so.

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
the track's instrument, and its MIDI output if it has one (MIDI Thru, see
[midi-output.md](midi-output.md#5-midi-thru-playing-the-synth-from-a-keyboard)), with the
transport stopped or running. **Options › MIDI Thru** (on by default) switches this off for every
track; recording goes on regardless.

- Notes, the sustain pedal, the other controllers, pitch bend, aftertouch and program changes
  reach the instrument, except a CC assigned with MIDI Learn, which moves its mixer control instead.
- Several devices or channels can play one track. A note held on two of them sounds until both
  let go, and each has its own sustain pedal.
- Taking the track out of record, or switching its monitor off, ends the notes that are held.

Without a keyboard, **Window › MIDI Keyboard** plays the same way: click and hold a key (left
button), or slide across the keys. From the computer keyboard, Tab to the keys, move between them
with the Left and Right arrows (Home and End for the ends), and hold Space or Enter to play the
focused key; each key is named after its note (middle C, note 60, is C3). Without the GUI,
`midi.keyboard_send` plays the open window: `{"note": 60}` sends a note on (velocity 100, or
`"velocity"` 1 to 127) and `{"note": 60, "on": false}` its note off. While it is open it counts as a MIDI input, listed as *MIDI Keyboard* (its id is
`soundcraft:midi-keyboard`, which no device takes), so the instrument is heard and a record pass
takes what it plays even when no device is connected.
While the transport is stopped, a click (or Space or Enter) also step-enters the note into the
selected MIDI clip at the insertion point and moves on by an eighth note; during playback or a
record pass a key only plays.
Closing the window ends the notes it holds; during a record pass they end there in the take,
which stays complete (closing the window is not lost input). A device whose own port is called *MIDI Keyboard*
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

Record-enable one or more MIDI or instrument tracks and record as usual: **Record** arms the
transport (Record Ready: the button flashes and nothing moves), then **Play** or Space starts the
pass; Record again or Stop disarms. Play Edit and Play Timeline turn Record Ready off and only
play. Half-Speed is refused in Record Ready, since a pass cannot record at half speed yet: Record
Ready stays on and the status line says so. F12 or Cmd+Space (Ctrl+Space on Windows and Linux)
record at once. No audio input is needed for a pass that records MIDI only.

**Wait for Note** (the first button of the Transport window's MIDI controls, View › Transport ›
MIDI Controls, and the note key after Click and Tap in the toolbar) makes the pass wait for you:
with it on, Record (or F12, Cmd+Space / Ctrl+Space) arms the transport and Record, Play and Wait
for Note flash; the first MIDI event you play starts the pass, and that event is recorded at
the start point (the insertion point, or the start of the punch or loop range; the timeline
selection's when it is not linked to the edit selection). Don't press Play: Play still starts
the pass at once.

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
  nothing from before the note is kept. A bus recorded in the pass lines up the same way.
- Waiting is not playback: what you play while the transport waits is not kept for
  [Retrospective Record](#retrospective-record), and the event that starts the pass is the
  take's. The last playback stays for Retrospective Record while the transport waits, also
  when Stop or Record cancels the wait; the pass that a note starts empties it, as every record
  pass does.
- It cannot be on with Count Off: switching one on switches the other off.
- Stop or Record again cancels the wait; nothing is recorded. A dialog that opens (New Session,
  Open, a question about unsaved changes, any other window that needs an answer) end Record Ready
  too, and so does a session being opened while it waits for a note, so no note starts a pass
  behind them.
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
program changes. During the pass, a MIDI or instrument track put in record starts recording at
that moment, and one taken out of record ends its take there (a key still held then ends
there). A key pressed before the change counts as played before it, also when the audio engine
takes it in only afterwards. A key or controller played just after a track was put in record
counts as played at the start of its take even when the audio engine placed it a little before
(up to one audio buffer), so a short note there is not lost. When the take started in the pre-roll of
a punch pass, that is before the punch range: what is played there stays in the pre-roll, so a note
played and released before the range leaves nothing, and a track put in record there that played nothing in the range gets no clip.
While the audio engine has not yet answered an earlier pass (it may be stalled), a track put in record waits
for it, the status line says so, and its take starts when the answer comes. A key already held when a track is put in record is recorded from that moment only
when the track was playing it then (input monitoring on, and its MIDI input took the key from when it was pressed);
otherwise the track was not sounding it (taking a track out of record ends the notes it plays, and an input that
does not take a key ends it or never plays it), and it is not recorded. Taking a track out of record and putting it
back within one screen refresh does not end its notes: the audio engine never heard the track out of record. Each such part is a clip of its own, and the pass stays one undo step. In a loop pass
every part covers the loop, so the parts of one track are one clip with what each part recorded. Changing a recording track's MIDI input during the pass
ends its take at that moment (the transport plays on); it records again once taken out of record
and put back. No audio track's record enable changes until the pass stops (the R button says so),
and a record-enabled audio track keeps its input (the input selector refuses the change, and Undo
and Redo leave it as it is). A track that received nothing gets no clip. The clip covers the pass, the punch range, or the loop. A punch
stopped before its end (Stop, or Record pressed again) replaces only up to the stop: the notes after
it stay, and a key held at the stop ends there. A key
pressed before a punch range (during the pre-roll) and still held when it starts is recorded
from the start of the range. An earlier note that still sounds where the take begins ends there,
unless its clip is locked. No note is deleted for this, and none is stored shorter than one tick.
So when the track's Real-Time Properties lengthen its notes, one that starts right before the take
can still sound a moment into it: at most 9 ticks (960 make a quarter note), at 1000 % duration.
Recording from an insertion point with pre-roll on starts at the
insertion point: the pre-roll only plays, like a punch range with no end. Stopped inside the
pre-roll, the pass records nothing and leaves no take file.
One **Undo** removes the take. To throw a take away while it records, or in the post-roll after an
automatic punch-out has ended it, press **Cmd+.** (**Ctrl+.** on Windows and Linux): the transport stops
and nothing is kept, in loop record every pass of it. Once the punch-out has placed the take, the key takes
it back out of the session and its undo step; it is refused, with a message on the status bar, when an edit
made since changed what the take put in (clips on its playlists, the stored timing of a MIDI clip it cut or
added, settings on a clip it added, or the room tone or a plugin that plays its audio).
A finished part of a long take that the session uses (linked into it while the take went on)
stays on disk, as after Stop, and a file that can't be deleted is named on the status bar. With
**Options › Destructive Record** on, the key is refused: recording goes on, the status bar says
why, and the take is kept when you stop. While only playing, outside a post-roll with a take, the key is
Stop, and while stopped it does nothing.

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
point (Reference Guide p.1057). In loop recording that is in the round it began in. On Linux
(ALSA) the MIDI library hands a message that arrives in several parts over only once it is whole,
so there such a message is placed where its last part arrived; macOS hands over each part as it
comes. On Windows SysEx is not received for now: the buffers it needs are not given back by a driver
whose device is unplugged, or, on some virtual MIDI drivers, whose other ports are removed or
created, and every port of that driver could then not be heard again until SoundCraft restarts. A
SysEx message has no channel, so a track takes the SysEx of the device its input listens to (of
every device when the input is *All*), whatever channel it is set to. A pass that received only
SysEx still makes a clip. As in Pro Tools, only what arrives while recording is recorded: SysEx sent
while the transport is stopped is not kept. A message longer than one delivery is put together
again. On playback and in a bounce, the clip's SysEx goes to the track's instrument, if that is a
CLAP, VST3 or Audio Unit plugin that takes MIDI: at its place, before the controllers and notes
there. (A VST3 plugin gets controllers in a list of their own, and decides itself which it reads
first; keep a reset a little ahead of the volume or pan that follows it.) An Audio Unit gets at most
eight of them at their exact place in one audio block; the rest of that block come a little early.
What comes before the place playback starts at is not sent again, so start before a patch dump to
have it take effect. A message that does not fit in the 64 KiB a plugin gets in one audio block is
left out. Sending SysEx to an external MIDI device is not there yet.

**Setup › MIDI › MIDI Input Filter…** keeps kinds of messages (for example aftertouch, or System
Exclusive) out of recordings. Choose **All** to record every recordable kind, **Only** to record only the checked
kinds, or **All Except** to record every recordable kind except those checked. The choice is saved
with the session. Real-time messages are not recorded, so their filter setting does not
change a take. To record a SysEx dump alone, as in Pro Tools, choose **Only** and check System
Exclusive (not on Windows for now, see above). A filter change during recording applies to the next pass,
so it cannot remove notes already played in this one.
Opening the dialog and cancelling it leaves the current filter unchanged. MIDI Thru continues to
play incoming messages independently of this recording filter.

With **Input Quantize** on, the notes of a take go to the nearest line of its grid when the pass ends,
or part of the way when its strength is under 100. The grid counts from the bar the recording
starts in, as **Event › Event Operations › Quantize…** counts it for a clip. Controllers stay where they were played, and so do a key held into the
recording and a note that would leave the clip. Repeats of one pitch played one after another stay
apart: when several would go to the same line only the nearest does, and a note ends by the time the
next one starts. Notes of one pitch that sounded together may still share a line. **Event › MIDI
Operations › Restore Performance…** puts the notes of the take back as they were played, in the
pieces of a split or trimmed clip and in copies of a part of it too. Do that before you record over
part of it. As with any clip that keeps its performance, Heal Separation doesn't join its pieces
again.

Switch it with the **IQ** key in the Edit toolbar, beside the metronome. Right-click the key (or press
Shift+F10 on it) for the settings: Grid, Strength and Swing. **Event › MIDI Operations › Input Quantize…** opens the same settings
anywhere. Scripts and agents use
`event.input_quantize {"enabled": true, "grid": "1/16", "strength": 100, "swing": 0}`. The settings
are saved with the session, and a change during recording applies to the next pass.

## Retrospective Record

What you play on a MIDI input while the transport runs without recording is kept, so a part played
along is not lost. **Event › Retrospective Record** (Option-Shift-Z) turns it into a clip on each
record-enabled or input-monitored MIDI or instrument track whose input took it (with none of those,
on the first selected MIDI or instrument track). The notes go where you heard them on the timeline,
as a record pass would have put them, and the clip spans the playback, from where it started to
where it stopped. Round a loop, the clip is the loop, and a key held over the loop end goes on from
the loop start; one held for a whole round or longer covers the loop. Playing on from somewhere
else leaves the loop: the clip then spans everything played, and a key held over the loop end
before that still goes on from the loop start, as long as it is let go before you play on (one
still held then is read in a line, from where it was pressed). Locating to a place ahead of the loop
while it plays leaves the loop in the same way; from a place past the loop end, the playback goes
back round the loop, and the clip is still the loop.

Only the last playback is kept: a new Play starts over, whether or not you play anything in it.
Nothing is kept while the transport stands still, also while it waits for a note (Wait for
Note). A key still down at Stop gets the shortest note
(a key let go after Stop is not seen). It holds up to 16,384 messages, dropping the oldest
(Retrospective Record then says that some of what was played was lost, also when it makes no clip). A record pass empties it,
and so does Retrospective Record once it made a clip, so a second Retrospective Record adds nothing.
When the audio engine does not answer a Stop within a tenth of a second, the clip is made of what
is there, and the status line and the reply (`confirmed: false`) say its last notes may be missing.
Punching out while the transport plays on starts it over from there, and so does a clip made while
the transport still plays: what you play next is kept for the next one. Until the next playback,
Retrospective Record does not replace a clip it made, or a take you punched out, earlier in the same
playback (round a loop, every clip is the loop again): within its range the new clip holds what that
one holds, edits included, and what you undid or deleted does not come back. A muted or locked
earlier clip stays as it is, under the new one. The part after a separation in an earlier clip is a
new clip, and is replaced like any other. Opening or starting another session lets it go. Input
Quantize applies, on the session's grid (a note it would move out of the clip stays where it was
played), and Event › Restore Performance brings back the notes as played. One **Undo** removes the
clip.

## 5. Without the window

`soundcraft-cli` and a headless MCP session reach the same devices. They open them only while a
command runs, so nothing is taken from another program in between.

- `setup.midi_input_devices {}` lists the devices, with `open` true for each one that could be opened.
  `{"disable": ["Drum Pad"]}` leaves a device out for the rest of that run; the switches in the
  window's Playback Engine are not read or changed. Give the whole name as listed; one that matches no
  device comes back in `not_connected`.
- `transport.record {"seconds": 30}` records onto the record-enabled MIDI and instrument tracks, from
  the insertion point or into the timeline selection (the edit selection while the two are linked),
  with pre- and post-roll and Loop Record as in the window (from an insertion point with pre-roll on,
  the pre-roll only plays and recording punches in at the insertion point). It ends after `seconds`,
  or at the end of the selection when that comes first. The reply gives the new `clips`, the range
  they cover (`from`, `to`), and `problems`, which is empty when the take is complete.
- `transport.play {"seconds": 30}` plays from the timeline selection (the edit selection while the
  two are linked), with pre- and post-roll and Loop Playback as in the window (looped playback plays
  the pre-roll once before the first round), or from `from`.

The keyboard is heard through the track's instrument, on the default audio output. Without an audio
output the take is still recorded, and `problems` says that nothing could be heard. A device that
another program holds, a device that disconnects during the take (even if it comes back before the
take ends), dropped SysEx messages, or a system MIDI error (during `transport.play` as well) are
reported in `problems` too. The command returns when it is over; an MCP client can ask for at most
600 seconds at a time. Ctrl+C ends it early and keeps the take, and `--save` still saves it; a second
Ctrl+C ends the program at once. A request to end the program (SIGTERM, or SIGHUP when its terminal
closes) does the same. A signal the parent ignored, as `nohup` does with SIGHUP, stays ignored, and the
others still keep the take. In `run` and `script`, if a later
command or `--bounce`/`--save` fails after `transport.record` made clips, the take is autosaved for
recovery and the error names the recovery folder. When an MCP client closes its connection, or the
server is asked to end, Play and Record stop at once. A take that was not saved, also one from
earlier, is kept as unsaved work by the engine's recovery: the window offers it when it starts. In a
confined session (plain `mcp` using the agent folders, or `--automation-write-root`), it is in
`SoundCraft Autosave` in the agent write folder instead, a session file with its audio. When it
cannot be written, `problems` says so. A record-enabled audio track records the default audio input
instead ([cli.md](cli.md#play-and-record-without-the-window)); audio and MIDI tracks together need
the window.

## Learn a mixer control

In the Mix window, right-click a track's Volume, Pan, Mute or Solo. For a bus send, right-click its fader or pan knob in the Send window, or right-click the send slot in Mix and open **Send level** or **Send pan**. Choose **MIDI Learn**, then move the hardware control. A continuous control accepts an absolute 7-bit CC by default. For an encoder that sends 64 at rest and signed increments around 64, choose **MIDI Learn (relative, center 64)**. Relative mixer moves start from the nearest position on the 128-step CC scale. For Mute and Solo, a momentary button must send both a press and a release to toggle once per press. Choose **MIDI Learn (hold button)** for a controller that alternates on and off values on successive presses, or to engage a momentary switch only while held. Configure a press-only pad to send a release to use Toggle.

The menu shows the input port, MIDI channel and CC number. Choose **Forget MIDI Assignment** to release the control, or **Escape** to cancel learning. Saving the project preserves the assignments and control modes. A pad that sends CC can control the mixer. Pads that send notes still play the instrument.

The assigned CC goes to the mixer. Notes, other channels and unassigned controls still reach monitored instruments and MIDI takes. During Learn, the first eligible unassigned knob is reserved immediately. Switch pedals (64–69), bank select (0/32), data entry (6/38), RPN/NRPN (98–101), increment/decrement (96/97) and channel-mode messages (120–127) stay on the performance path. An instrument keeps the last value it received from a newly assigned CC. Before learning a modulation wheel or expression pedal, return it to the value you want the instrument to keep.

A knob turn ends after 300 ms after its last value change. A repeated absolute value leaves the timeout unchanged. The 300 ms are counted from when the values arrived, so a stalled window neither joins turns across a pause nor splits a turn that had none. Overlapping turns share one undo step. Volume reaches unity at 95 and pan centers at 64. During playback, track Volume, track Pan and Send Level write automation on tracks in Touch, Latch, Touch/Latch or Write mode; in Off, Read or Trim mode they change the live mix only. Touch ends at release. Latch and Touch/Latch continue a ride until Stop. Write records throughout the pass. MIDI moves of Send Pan, Mute and Solo change the live mix without writing automation points.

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

On Windows a device that is plugged back is heard only when no MIDI connection SoundCraft opened
before it is still open. So when a device is plugged in or back, or switched on, SoundCraft closes
every MIDI input and every MIDI output for a moment and opens them again (the log says "every input
is opened again"). A device unplugged and plugged back faster than SoundCraft looks at the list
(every two seconds) is noticed too: Windows reports its removal, and its old connection is replaced.
Keys held on the other devices stay held when their inputs open again within 20 ms; when that takes
longer, the notes they hold are released, a key released meanwhile would not be heard, and a take
recording then says that input was dropped. Notes sounding on MIDI outputs end at that moment
([MIDI output](midi-output.md)).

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
checkboxes do; the reply lists each device's `name`, `enabled` and `open`. Without the window it
switches them for that run only (section 5).

`setup.midi_studio` replies with the `devices` names kept in the session (a list it stores,
nothing more). In the desktop app the reply also has `ports`, the MIDI input ports as the system
names them, and `opened`; a headless query returns `devices` only. With `{"open": true}`, as the
menu item does, it opens Audio MIDI Setup on macOS (`opened` names it); elsewhere, or without the
desktop app, it fails with the reason. See [control-protocol.md](control-protocol.md).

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
