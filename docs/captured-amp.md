# Captured Amp: playing through recorded amps and pedals

A *capture* is a recording of how a real amp or pedal answers to a guitar, kept in a small `.nam`
file, the open format of Neural Amp Modeler. The built-in **Captured Amp** effect plays such a file:
the guitar goes in clean and comes out as it would from that amp.

SoundCraft comes with no captures. You download the ones you like and load them.

## 1. Get a capture

People share captures online, many of them free, for example on [TONE3000](https://www.tone3000.com).
Each has its own terms: check them before you use one in a release.

- Download the `.nam` file. If you get a `.zip` pack, unpack it first.
- Keep the files in any folder you like. SoundCraft asks for the file and needs no special place for it.
- The page or the file's name usually says what was recorded: **a pedal**, **an amp alone** (often
  "head", "amp only" or "DI"), or **an amp with its speaker** (often "full rig" or "cab"). That matters
  in step 3.

## 2. Load it

1. In the Mix window, click an empty insert on the guitar's track and choose **Captured Amp**, under
   Harmonic.
2. In its window, press **Load Amp File…** and choose the `.nam` file. Its name is shown beside the
   button. Until then the track passes unchanged.
3. To play live, turn on input monitoring on the track.

The session keeps a copy of the file, so the song still plays if you move or delete the original.

## 3. Add a speaker if the capture has none

An amp alone sounds thin and fizzy without a speaker. Put a **Convolution Reverb** in the next insert, press
**Load Impulse Response…**, choose a recording of a speaker cabinet (an audio file, also shared online),
and set **Mix** to 100 %. A capture of an amp with its speaker needs no cabinet after it.

For a pedal in front of an amp, use two Captured Amps: the pedal in the first insert, the amp in the next.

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
`mix.plugin_presets {track, slot, folder}` lists the `.nam` files in a folder. See [mcp.md](mcp.md).

## Limits

- Each file is a neural network that runs while the track plays, so it costs more than most effects,
  and a large network costs more than a small one.
- When the file was made for another sample rate than the session's, the sound is converted there and
  back. That adds a short delay, which delay compensation makes up for when a song plays back.
- It works as an insert, not in AudioSuite.
