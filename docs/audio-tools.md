# Offline waveform tools

On Windows, install the base model with [Stem Manager](#stem-manager) or use
the [manual Python 3.12 setup](neural-stems.md) for a fresh installation.
Stem Manager includes SciPy and WORLD in its base pack.

### Find the active Windows environment

Close SoundCraft before changing packages manually. Run this PowerShell
block again after each **Install** or **Check setup**. A successful setup
switches the worker to a new pack. Use `$python` for extra packages and
`$dir` for model weights, including `tiny.pt`. A missing dependency in an
active pack never makes the worker search the old environment.

```powershell
$ErrorActionPreference = 'Stop'
$base = Join-Path $env:LOCALAPPDATA 'SoundCraft\demucs'
$marker = Join-Path $base 'active-pack'
$dir = $base
if (Test-Path -LiteralPath $marker) {
    if ((Get-Item -LiteralPath $marker).Length -ne 37) {
        throw 'Invalid active-pack marker'
    }
    $pack = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($marker))
    if ($pack -cnotmatch '\Apack-[0-9a-fA-F]{32}\z') {
        throw 'Invalid active-pack marker'
    }
    $dir = Join-Path $base $pack
}
$python = Join-Path $dir 'Scripts\python.exe'
if (!(Test-Path -LiteralPath $python -PathType Leaf)) {
    throw 'Install the base environment first'
}
& $python -I -c "import sys; print(sys.executable)"
if ($LASTEXITCODE) { throw 'Cannot run the active interpreter' }
```

Without a marker the worker uses the original environment directly under
`SoundCraft\demucs`. The worker also falls back there if it cannot resolve
the marker. The snippet stops on an invalid marker so you can check the
installation before changing packages.

For a manual installation, add SciPy with the interpreter selected above.

```powershell
& $python -I -m pip install scipy==1.15.3
if ($LASTEXITCODE) { throw 'Package installation failed' }
```

On Unix, run `~/.local/share/soundcraft/demucs/bin/python -m pip install scipy==1.15.3` in the base environment.

Open Clip > Waveform Editor > Audio tools. These offline tools work on both channels
of the current selection. Preview runs in isolation. Apply creates private media
and can be undone. Keep the selection unchanged until the background job completes.
Use Cancel processing to discard a job. Audio does not leave the machine.

Studio Voice combines optional pretrained Hybrid Demucs vocal isolation with
high pass filtering, late-energy suppression, sibilance and breath attenuation,
presence EQ and envelope compression. Wet mix controls the blend. It is an estimate,
especially for singing, overlapping voices, quiet speech and strong room reflections.

Use `clip.wave_process` with clip, page, start, end and tool. The non-editing
`clip.wave_analyze` returns the report. Studio Voice accepts tool `studio_voice`,
ai (boolean), amount, room, wind and breaths (0 to 1).

From the repository root run `& $python tests/audio_tools.py -v` for the optional integration tests.

## Transcript editor

Install openai-whisper==20250625 with the same interpreter. Put [Whisper tiny](https://openaipublic.azureedge.net/main/whisper/models/65147644a518d12f04e32d6f3b26facc3f8dd46e5390956a9424a650c0ce22b9/tiny.pt) in the environment root as tiny.pt. The worker verifies its digest. Select speech and transcribe. Speaker estimates cluster utterances by spectral shape and may confuse similar voices. Review timed word checkboxes, preview cuts, then save captions to a new path before applying. Captions are relative to the selection, with one cue per word. Transcripts are temporary. The word_cuts tool also accepts timed words with text, start and end in seconds and an optional cut flag.

## Music arranger

Tool arrange uses the detected beat grid, defaulting to groups of four if meter is uncertain. The automatic path preserves the first and last bars, estimates repeated high-energy sections and minimizes jumps in pitch class, tempo and energy. These section labels are hints. Set seconds, choose variant 0 to 9, optionally protect vocals using the model, preview and adjust bar numbers. Time stretching fits the final duration. Manual order overrides automatic choices.

## Pitch graph

Install pyworld==0.3.5 in the same environment. Select 0.1 to 45 seconds of monophonic audio. Detect notes, adjust the root and scale and re-detect to see new targets. Drag notes vertically or use numbered semitone offsets. Preview renders WORLD synthesis with adjustable vibrato, formant shift and dry blend. Stereo uses one shared pitch estimate.

## Essential audio

Tool essential accepts role Auto, Dialogue, Podcast, Music, Effects, Ambience or Vocals. Automatic suggestions estimate foreground voice with Hybrid Demucs on up to twelve seconds and use levels and gaps to choose a role. Confirm the suggestion or select a role manually. The adjustable preset changes tone, level and stereo width. Related tools have their own preview and apply controls.

## Mastering assistant

Tool master provides adjustable loudness and true-peak targets, linked three-band compression, width, reference tone matching (reference clip ID, first page) and crest / loudness reports. Presets are starting points. Preview shows the rendered meter readings. Export and verify WAV writes a new file, decodes it and reports its measured LUFS and true peak. The ceiling has priority over loudness.

## Stem manager

On Windows with a per-user Python 3.12 install, open Local model setup and choose
Install for the base environment first. This explicitly runs pip in a dedicated
environment and fetches the weights. Check setup runs the installer again and
verifies the existing model digest. No packages or weights ship with SoundCraft.
Review the terms for TorchAudio, OpenAI Whisper and Meta Demucs before installing.

- HDemucs and processors install CPU PyTorch, TorchAudio, NumPy, SciPy, WORLD
  and a 335 MB model. Allow several GB of storage.
- Whisper tiny installs openai-whisper 20250625 and its 76 MB multilingual weights.
- Guitar and piano installs demucs 4.0.1 and the experimental six-source
  [checkpoint](https://dl.fbaipublicfiles.com/demucs/hybrid_transformer/5c90dfd2-34c22ccb.th).
  The serialized checkpoint is loaded only after verification of the full digest.
  Piano quality depends on the material. Prefer CUDA requires a compatible
  GPU build of torch and torchaudio installed separately in the active pack.
  Running base setup again can replace those builds with CPU versions.

Use Whole song to go beyond the editor page. Processing reads overlapping source
windows, then creates aligned muted tracks. Stem PCM is limited to 1 GiB per clip.
Queue complete clips processes each in order, one undo per successful clip.
Progress and time estimates update at segment boundaries. Cancelling leaves completed
clips and any completed exports in place. Optional karaoke WAV export sums all
non-vocal sources in an existing folder. Use a fresh folder to avoid name collisions.

For one clip, clip.wave_stems accepts backend extended, whole, six and gpu.
The returned device reports the actual inference backend.

When fitting an arrangement to duration, stretching applies to the complete arrangement, including any pickup and tail. The boundary material stays in sequence, but its timing can change.
