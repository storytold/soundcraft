# Local four-track separation

The optional **AI separation (Hybrid Demucs)** checkbox uses the pretrained
[TorchAudio HDemucs high MUSDB Plus model](https://docs.pytorch.org/audio/2.8.0/generated/torchaudio.pipelines.HDEMUCS_HIGH_MUSDB_PLUS.html).
SoundCraft does not ship Python, packages or model weights. Review their terms
before installing. The ordinary DSP path needs none of these.

## Windows x64 setup

If you already use Stem Manager, follow
[Find the active Windows environment](audio-tools.md#find-the-active-windows-environment)
before adding packages or weights. The steps below create a new manual
installation only.

Use Python 3.12 and a fresh environment. In PowerShell, run the following under
your own account. Allow several GB of space. The downloads are needed once.

```powershell
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'SoundCraft\demucs'
if (Test-Path $dir) { throw 'Use an empty installation path' }
py -3.12 -m venv $dir
$python = Join-Path $dir 'Scripts\python.exe'
& $python -m pip install --index-url https://download.pytorch.org/whl/cpu torch==2.8.0+cpu torchaudio==2.8.0+cpu numpy==2.2.6
if ($LASTEXITCODE) { throw 'Package installation failed' }
$file = Join-Path $dir 'hdemucs.pt.download'
curl.exe -fsSL https://download.pytorch.org/torchaudio/models/hdemucs_high_trained.pt -o $file
if ($LASTEXITCODE -or (Get-FileHash $file).Hash -ne 'a004b2790d73ffeaa535db458a1a79b539dfdbafbccc31f275d07e632ebd7816') { throw 'Invalid model file' }
Move-Item -LiteralPath $file -Destination (Join-Path $dir 'hdemucs.pt')
```

On Unix the worker looks for a compatible Python environment at
`~/.local/share/soundcraft/demucs`, with `bin/python` and `hdemucs.pt`.
Only install trusted packages there. Python runs in isolated mode with the
worker code embedded in SoundCraft. The app checks the weight digest before loading.

## Use

Select mono or stereo audio in **Clip > Waveform Editor > Audio tools >
Automatic separation**, enable AI and choose **Separate into four tracks**.
The CPU processes overlapping six-second windows at 44.1 kHz. Longer selections
take time. Cancel discards the job. Keep the editor open and avoid changing the
session during inference. The selection must fit the current page and at most
8,388,608 resampled frames. The original stays untouched. Unmute the new tracks before listening. Solo them if needed and mute the original to avoid doubling. If separation is the latest undoable action, one Undo removes all four. Some instruments can bleed across tracks.

The command `clip.wave_stems` accepts `"backend":"demucs"` for synchronous
offline use. The default is `"dsp"`. Missing AI dependencies fail explicitly.
Audio travels through local pipes. No audio is uploaded or written to temporary files.
