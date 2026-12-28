# Captured Amp: playing through recorded amps and pedals

A *capture* is a recording of how a real amp or pedal answers to a guitar, kept in a small `.nam`
file, the open format of Neural Amp Modeler. The built-in **Captured Amp** effect plays such a file:
the guitar goes in clean and comes out as it would from that amp.

SoundCraft comes with no captures. You download the ones you like and load them.

## 1. Get a capture

People share captures online, many of them free, for example on [TONE3000](https://www.tone3000.com).
Each has its own terms: check them before you use one in a release.

- Download a `.nam` file, or a `.zip` pack with several. A pack needs no unpacking.
- For a few files, any folder will do. For more, let SoundCraft list them: see step 3.
- The page or the file's name usually says what was recorded: **a pedal**, **an amp alone** (often
  "head", "amp only" or "DI"), or **an amp with its speaker** (often "full rig" or "cab"). That matters
  in step 4.

## 2. Load it

1. In the Mix window, click an empty insert on the guitar's track and choose **Captured Amp**, under
   Harmonic.
2. In its window, press **Load Amp File…** and choose the `.nam` file. Its name is shown beside the
   button. Until then the track passes unchanged.
3. To play live, turn on input monitoring on the track.

The session keeps a copy of the file, so the song still plays if you move or delete the original.

## 3. Keep your captures in one folder

Choose one folder for everything you download, and the Captured Amp's window lists what is in it.

1. Make an empty folder, for example `Captures` in your Music folder.
2. In the Captured Amp's window, press **Captures Folder…** and choose it. SoundCraft remembers it for
   every session.
3. Press **Add Captures…** and choose what you downloaded, a `.zip` pack or a single file. A pack can also
   be dropped on the window; a single file dropped there is played, but not put in the folder. A pack gets
   a folder of its own there. Only captures are taken out of it, and nothing
   that is there already is replaced. You can also copy files into the folder yourself and press
   **Read Folder Again**. If adding a single file to an external drive is interrupted, a part of it may be
   left there: delete it from the folder, and add the file again.

The list is sorted by type: pedals, amps, amps with a speaker, and so on. Click one to play it, step
through them with **Previous Capture** and **Next Capture**, or search by name, pack, make or type.
Below the list stands what the file says about the capture that plays: the gear, its tone and who made it.

The type comes from the file, or from words in the pack's name, such as "Fuzz". If it is wrong, choose
another under **Type** while the capture plays, or write one of your own and press **Set Type**. **Whole
pack** sets it for all the captures in the same folder, also those you gave a type of their own. The types are kept in a small file in the folder,
`soundcraft-captures.json`, and the captures themselves are not changed.

Impulse responses, the audio files that hold a speaker cabinet, a reverb or an echo, can lie in the same
folder. The IR Reverb's window lists those in the same way.

## 4. Add a speaker if the capture has none

An amp alone sounds thin and fizzy without a speaker. Put an **IR Reverb** in the next insert, press
**Load Impulse Response…**, choose a recording of a speaker cabinet (an audio file, also shared online),
and set **Mix** to 100 %. A capture of an amp with its speaker needs no cabinet after it.

For a pedal in front of an amp, use two Captured Amps: the pedal in the first insert, the amp in the next.

## 5. See the whole chain on the Pedalboard

**Window › Pedalboard** shows the inserts of the selected track as boxes, in the order the sound goes
through them: pedals, amps, cabinets, and plain boxes for other effects. It is another view of Inserts A
to J, so what you change there changes in the Mix window too.

- **+ Add Capture** opens your captures folder below the boxes. A click puts a capture after the last
  effect, with the plugin that plays it: the Captured Amp for a `.nam` file, the IR Reverb for an audio
  file. **+ Other Effect…** opens the list of all plugins.
- Drag a box to another place, or use **<** and **>** below it. **Change** puts another capture in its
  place, **Open** shows the plugin's own window, and **×** takes it out.
- The foot switch turns the effect on and off.
- While you choose with **Change**, you can set the capture's type, its colour and, for a cabinet or an amp
  with a speaker, which speakers it is drawn with. A name with "4x12" in it sets that by itself. These only
  change the picture, never the sound.

A usual order is pedals, amp, speaker cabinet, then delay and reverb.

## The knobs

| Knob | What it does |
|---|---|
| Input | The level into the amp. More gives more distortion, as turning up the guitar does. Turn it up if your guitar comes in quietly |
| Bass, Mid, Treble | Shape the sound after the amp. In the middle (5) they change nothing |
| Output | The level out |
| Match Level | Brings files that say how loud they are to the same level, so you can compare them |

The amp's own knobs stand where they stood when it was recorded: a file is one setting of one amp. For
another gain setting, load another capture.

## From the command line, or for an agent

`mix.insert` with `captured_amp`, then `mix.load_plugin_preset {track, slot, path}`.
`mix.capture_list {folder}` lists a folder of captures by type, `mix.capture_add` puts a pack or a file into
it, `mix.capture_type` sets a type and `mix.capture_info` says what is fixed in one capture. See
[control-protocol.md](control-protocol.md) and [mcp.md](mcp.md).

## Limits

- Each file is a neural network that runs while the track plays, so it costs more than most effects,
  and a large network costs more than a small one.
- When the file was made for another sample rate than the session's, the sound is converted there and
  back. That adds a short delay, which delay compensation makes up for when a song plays back.
- It works as an insert, not in AudioSuite.
