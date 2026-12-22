# Offline waveform tools

Start with the [local Python environment and base weights](neural-stems.md).
Use Python 3.12. Install the extra packages in that environment, once, from PowerShell.

```powershell
$python = Join-Path $env:LOCALAPPDATA 'SoundCraft\demucs\Scripts\python.exe'
& $python -m pip install scipy==1.15.3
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
