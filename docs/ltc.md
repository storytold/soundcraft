# Linear Timecode (LTC)

SoundCraft can read LTC from an audio file. LTC is the audio timecode defined by SMPTE 12M: a
biphase-mark signal, 80 bits per frame, carrying hours/minutes/seconds/frames, a drop-frame flag
and user bits.

**This is the reader only.** The codec can also encode LTC, but there is no writer command or UI
yet. Live LTC input/output and transport chase are not in this release either. MTC chase is
separate; see [`midi-input.md`](midi-input.md).

## Rates

LTC is supported at 23.976, 24, 25, 29.97 non-drop, 29.97 drop-frame and 30 fps. LTC has no
frame-rate field: 23.976 is read as 24 fps at 1000/1001, and 29.97 non-drop as 30 fps at
1000/1001. The reader measures the frame period to tell them apart. The drop-frame flag
distinguishes 29.97 drop from 30 non-drop.

## Read LTC from an audio file

```sh
soundcraft-cli run --demo --cmd 'file.read_ltc={"path":"ltc.wav"}'
```

The result is a summary: detected rate, first and last timecode, frame count, direction(s), parity
errors and up to `max_frames` frames with their sample positions.

Options:

- `rate` — a rate label; when omitted, the reader tries the supported rates on the first ten
  seconds and uses the one that decodes the most frames.
- `channel` — the audio channel to read; default 0.
- `speed` — the playback speed, 0.25 to 4.0; default 1.0. Use it for a file recorded or played at
  another speed.
- `max_frames` — how many frame entries to return; default 4096, maximum 65,536.

A reversed file decodes with `direction: "reverse"` and descending timecodes. Plain audio, silence
and noise produce no frames.

## Limits

- A file larger than 512 MiB is refused without being read whole, and one that decodes to more
  than 2^30 samples (all channels together, the same limit as an import) is refused rather than
  scanned.
- Reverse and shuttle decoding need the `speed` option; the decoder does not infer the speed.
- The reader reports parity errors but does not reject a frame on parity alone; field validation
  and the sync word decide.
- There is no writer command, live LTC input, output routing or chase yet.

## Automation

The reader goes through the same file checks as every other path: a command reading a file must be
inside a read root. See [mcp.md](mcp.md#confining-file-access).

The codec is in `crates/ltc` (`soundcraft-ltc`); it has no device dependencies and compiles for the
web build.
