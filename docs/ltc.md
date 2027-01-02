# Linear Timecode (LTC)

SoundCraft can write and read LTC as an audio file. LTC is the audio timecode defined by SMPTE
12M: a biphase-mark signal, 80 bits per frame, carrying hours/minutes/seconds/frames, a
drop-frame flag and user bits.

Live LTC input/output and transport chase are not in this release. MTC chase is separate; see
[`midi-input.md`](midi-input.md).

## Rates

LTC is supported at 23.976, 24, 25, 29.97 non-drop, 29.97 drop-frame and 30 fps. LTC has no
frame-rate field: 23.976 is read as 24 fps at 1000/1001, and 29.97 non-drop as 30 fps at
1000/1001. The reader measures the frame period to tell them apart. The drop-frame flag
distinguishes 29.97 drop from 30 non-drop.

## Write LTC to an audio file

```sh
soundcraft-cli run --demo --cmd 'file.stripe_ltc={"path":"ltc.wav","start":"01:00:00:00","seconds":60,"rate":"30","sample_rate":48000,"level_db":-20}'
```

Writes a mono 24-bit PCM WAV whose first frame is exactly `start`, with continuous biphase-mark
LTC and no fades. The File › Export › Linear Timecode… menu command opens a path prompt with
the defaults; the other options are available through the command.

Options:

- `start` — first timecode; default `01:00:00:00`. Must be valid at the chosen rate (for
  drop-frame, frames `00` and `01` are skipped at the start of a minute not divisible by 10).
- `seconds` — duration; default 60, maximum 3,600. Must be positive.
- `rate` — a supported rate label; default is the session frame rate. The window's path prompt
  has no rate picker, so in a session set to 48, 50 or 60 fps the menu item reports that LTC does
  not support that rate; pass a supported `rate` through the command instead.
- `sample_rate` — integer Hz; default is the session sample rate.
- `level_db` — output level, −60 to 0 dBFS; default −20.
- `replace` — overwrite an existing file; default false. A destination used by the session's own
  media or linked recordings, or the open session file, is refused even with `replace`.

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
- The writer makes mono 24-bit WAV files only, up to one hour; pull-up/pull-down and rates above
  30 fps are not supported.
- On Unix volumes where a new file cannot be published atomically without replacing an existing
  name (some FAT-family volumes), a new export is copied into an exclusively created destination
  instead. If that copy fails, the command reports the error and may leave an incomplete file at
  the destination; if another writer removes, replaces or shortens the destination while the copy
  runs, the command also reports an error instead of success. Retry with a different path; only remove or
  replace the existing file after checking that it is still your incomplete export, since another
  writer may have taken the name meanwhile.
- There is no live LTC input, output routing or chase yet.

## Automation

Both commands go through the same file checks as every other path: a command reading a file must
be inside a read root, and one writing a file must be inside a write root. See
[mcp.md](mcp.md#confining-file-access).

The codec is in `crates/ltc` (`soundcraft-ltc`); it has no device dependencies and compiles for the
web build.
