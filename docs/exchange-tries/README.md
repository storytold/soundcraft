# Tries with other programs

Our tests only read AAF and OMF files that we built ourselves. This folder is the log of what happened
with real ones: songs from another program opened in SoundCraft, and ours opened there. You don't need
to know the code to add one, only the other program and about 15 minutes.

**A song you try stays with you.** Only the filled-in page goes here, never the song, its audio or
pictures of somebody else's work. Leave out names of people, clients and folders.

## Make a test song

Use a new, short song, about 20 seconds, with nothing private in it:

1. One mono and one stereo track. Say "left" on the left side and "right" on the right side, so you can
   hear if they got swapped.
2. Three clips on the mono track. Cut the start off the second one, so it begins in the middle of its
   recording. Leave a gap before the third.
3. A fade in, a fade out, a crossfade, and one clip turned down by 6 dB.
4. One track turned down by 6 dB and one panned to a side.
5. Two markers.

Write down where each clip starts and how long it is, in samples if the program shows them.

## From the other program to SoundCraft

1. Export the song as AAF, once with the audio inside the file and once with separate WAV files. For OMF only
   with the audio inside: SoundCraft can't import an OMF with separate files yet, and says so.
2. In SoundCraft choose **File › Import › Session Data…**, pick the file, analyze it and import all tracks.
3. Compare with what you wrote down, and listen.
4. Save, close SoundCraft, open the session again and listen once more.

If you can build SoundCraft, this does steps 2 to 4 and writes the numbers for you:

```sh
cargo xtask exchange song.aaf                      # its WAV files are beside it
cargo xtask exchange song.aaf --media <folder>     # or in this folder
```

The page it writes, `target/exchange/result.md`, lists every clip with its start, length, place in its
file, channels, fades and gain, the markers, and the notes of the import without their folder names. It also
says if the clips, the markers and the sound are the same after saving and opening again, and fails if they
aren't. It compares what SoundCraft imported with what it opened again, not with your song: check the clip
table against what you wrote down. It doesn't change the song, your settings or your sessions, and refuses
a page name that is the song or the session. Whether the song sounds right is still for your ears.

## From SoundCraft to the other program

**Waits on [#2597](https://github.com/storytold/soundcraft/pull/2597)** for AAF and
[#2140](https://github.com/storytold/soundcraft/pull/2140) for OMF: until then SoundCraft can't export these.

1. Make the test song in SoundCraft and export it, once with the audio inside and once with separate files.
2. Open it in the other program, compare and listen.
3. Before you blame the other program, check that our file is good:
   `cargo xtask exchange song.aaf --from song.scraft` also compares its sound with the session it came from.
   The result is on the page. A difference there doesn't make the command fail. When that session has audio
   files missing or plugins that failed, the page says it was not compared.

## Write it down

Copy [`TEMPLATE.md`](TEMPLATE.md) to a new file in this folder, named by date, program and direction, such
as `2027-01-15-pro-tools-to-soundcraft.md`, and open a pull request. One file for each try, so nobody has
to merge. No GitHub know-how? Paste the filled-in template as a comment on
[#2135](https://github.com/storytold/soundcraft/issues/2135) and someone will add it.

A try that went wrong is as useful as one that worked. If something is lost or in the wrong place, open an
issue for it and link it in the page.

## Still to try

| Try | State |
|---|---|
| AAF from Pro Tools, audio inside and separate | not tried |
| AAF from another audio or video program | not tried |
| OMF from another program | not tried |
| Our AAF in Pro Tools | waits on #2597 |
| Our AAF in another audio program | waits on #2597 |
| Our OMF in another program | waits on #2140 |

Take a line out when a page for it is here.
