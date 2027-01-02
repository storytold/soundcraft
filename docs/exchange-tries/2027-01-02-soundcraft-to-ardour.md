# SoundCraft to Ardour 8.4

| | |
|---|---|
| Date | 2027-01-02 |
| SoundCraft | `main` at `e0ad64514`, exported with `soundcraft-cli` |
| System | Linux, Ubuntu 24.04 (Ardour 8.4.0 from its packages) |
| File | AAF, each song with audio inside and with separate files: 48 kHz and 96 kHz, 24 bit |
| Export settings | `file.export_aaf` with `audio` `embedded` and `files`, `bit_depth` 24 |

Four songs made for this, all of noise: an everyday one (29.97 drop from 01:00:00;00, volume, pan and automation,
clip gain, fades, a crossfade, a stereo track, two markers), one with 44.1, 48, 88.2 and 96 kHz files in it, one at
96 kHz, and one with 300 clips on ten tracks. Ardour's saved session was compared with ours by number. Nobody
listened to it.

Right, wrong (with both values) or not tried:

| Check | Result |
|---|---|
| All tracks, with their names | right; a stereo track comes in as two mono tracks, `.L` and `.R`, as the export says |
| Clips start in the right place | right, to the sample |
| Clips have the right length | right, to the sample |
| Cut clips play the right part of their recording | right, to the sample |
| Left and right are on their own side | wrong: the `.L` and `.R` tracks have the right names, but both come in panned to the centre |
| Fades and crossfades | fades have the right length; a crossfade comes in as a fade in on the second clip, and the first one's end has no fade (0.5 s in ours). Fade shapes were not compared |
| Clip gain | right; a gain line was not compared |
| Track volume and pan | not there: the export leaves them out and says so |
| Markers | none came in (2 in ours) |
| What didn't come across is named in the notes | right for volume, pan, automation, fade curves and the stereo track; the crossfade and the markers are lost on Ardour's side, which says nothing |
| Everything is still there after save and reopen | not tried |
| It sounds the same | not tried |

What went wrong, and its issue: nothing found in our file. The audio was found both ways, also when it is in separate
files.

What the import or the other program said (without folder names): nothing.
