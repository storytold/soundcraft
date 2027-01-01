# Plugin matrix: real plugins, run by hand before a release

> **Last reviewed:** 2026-12-24 · **Last updated:** 2026-12-28 · **Change:** trivial (a signed run needs a release after 0.21.0; previously: plays each plugin in the app and opens its window; flag silent instruments for a listening check)

The tests load the small CLAP and VST3 plugins in this repository. Real plugins break in ways those
can't: a licence window, a thread of their own, many plugins in one file, settings that don't come
back. `cargo xtask plugins` runs every plugin installed on a computer through `soundcraft-cli`, then
through the app, and writes what happened as a table. It isn't part of CI: most plugins need a licence.

```sh
cargo xtask plugins                       # everything, into target/plugin-matrix/results.md
cargo xtask plugins --only reverb         # plugins with that in the name, the maker or the id
cargo xtask plugins --app none            # without the app: no windows open, and it takes less time
cargo xtask plugins --cli <soundcraft-cli> --app <soundcraft> --out <folder> --timeout 30
```

It builds an optimized `soundcraft-cli` and `soundcraft` first unless `--cli` and `--app` name them. With
`--cli` alone, the app beside it is used. A plugin takes some ten seconds.

- **Each step is a process of its own with a time limit** (60 seconds, `--timeout`). A plugin that
  crashes, hangs or waits for an answer in a window ends its own row and nothing else. Nothing is
  ever clicked. The first scan, which loads every plugin file, is the exception: it gets an hour, or
  `--timeout` if that is longer, and two minutes for each file.
- **Your settings and sessions are left alone by the check itself.** The scan, the settings and the sessions are in a
  new folder inside the output folder (`run-…`), removed when the run ends, or by the next run if you stopped this one with Ctrl-C.
  If one can't be removed, the command says so and the next run tries again. What stays is a folder of a run that was
  stopped in its very first moment, or on a drive that can't lock files: delete that one yourself. The plugins themselves are the installed ones, with their own files and licences.
  The plugins are real code, and the first scan loads every installed plugin file, `--only` too, with
  your account's permissions: the time limit stops the wait, not what a plugin already did. Run it on
  a computer whose plugins you trust.
- **SoundCraft opens and closes once for each plugin**, and comes to the front each time: leave the computer
  alone meanwhile, or use `--app none`. It is a SoundCraft of the run's own, with the run's settings, which
  doesn't look for updates. Nothing is armed or recorded, and the track's fader is all the way down, so nothing is heard
  (unless a plugin plays to a sound device by itself). If you stop the run with Ctrl-C on Windows, close the last SoundCraft yourself.
- **Without a sound device** the plugins still play in real time, on a clock of SoundCraft's own; whether they keep up with
  a device is skipped. Without a screen, or without the app, both steps in it are skipped. The line above the table
  says which of these it was.
- **On macOS a crashed plugin can leave the system's own crash window on the screen**, one for each crash. The check
  goes on past it.
- **The plugin folders you added in SoundCraft are searched**: a run takes the `folders` list of your
  `plugins.json` (in `SOUNDCRAFT_CONFIG_DIR` if set, else the app's settings folder; a portable app's
  `SoundCraftData` isn't looked in) and copies it into its own settings before the scan starts.
  A Nightly build keeps its settings in a profile of its own, which isn't looked in either: for the
  folders added there, set `SOUNDCRAFT_CONFIG_DIR` to that profile's folder. The
  plugins you hid and the formats you switched off aren't copied, so every plugin is still checked.
  `CLAP_PATH` and `VST3_PATH` add folders on top. A relative folder there is made absolute first, so
  on Linux and macOS one can't be used from a folder whose path has a `:` in it: name it from the
  root.
- **Folders and the plugins' own messages are left out of the table**, but it does list what is
  installed. Think before you publish one.
- **Every run writes the table anew**, one with `--only` too: use another `--out` to keep the last one.
  A run that ends with an error before the first plugin leaves the last table as it was.
  The table is replaced in one step, so a reader never sees half of one; two runs into the same
  `--out` still write the same file, and the last to finish wins: give each its own.

## Columns

| Column | What is done | What to look at |
|---|---|---|
| Loads | Inserted on a stereo track (an instrument on an instrument track, with a chord), then bounced | `no: …`, `crashed`, or `stopped at the time limit`, which is often a licence window |
| Sound | The bounce is checked | `very loud`. A gate or tuner can be `silent` by design. Check silent instruments as described below. `unchanged` is fine for an effect that does nothing until it is set, but also what a plugin that fails while it runs looks like |
| Repeats | A second bounce in the same process is the same | `no` is common: free-running modulation, noise |
| Setting | The first plain setting is moved well off its default, and what comes out before and after is compared | `not heard` is common: a setting of a part that is switched off |
| Reopens | The session with that change is saved, opened in a new process and bounced | `different by …`: the settings didn't come back as they were saved. `can't tell` when it never sounds the same twice |
| Delay left | Where the test noise comes out, against the same bounce without the plugin. The bounce makes up for the delay a plugin reports | `… samples late` or `early`: the reported delay is wrong, unless the effect is a delay with no direct sound. Up to 3 samples count as none: a filter moves a sound that much. `keeps changing`: it reported another delay every time it was asked |
| Plays | The saved session is opened in the app and played for two seconds | `crashed`, `stopped at the time limit`, `no: it put out invalid audio` (SoundCraft took it out of the sound), `no: the plugin is not loaded` (it loads in the command but not in the app), or `late: … of … blocks`: it took too long for the sound device, in two blocks or more and in more than one of a hundred. Try that one again on a computer with nothing else to do. `yes, without a device`: it played, and whether it keeps up wasn't looked at |
| Window | The plugin's own window is opened, left open for a second and closed, and then SoundCraft is closed | `crashed`, `stopped at the time limit`, `no: …` with the reason, or `…; closing SoundCraft: …` when the window was fine and the plugin failed at the end. `none` is a plugin without a window of its own |

A row worth a look is repeated at the end, under "To look at".

### When an instrument loads but stays silent

Two silent bounces can match even when the instrument never played. A `silent` instrument
therefore appears under “To look at”. It may need samples or a patch.

In a new session in the signed app, play the same notes before and after opening the
instrument’s own window. Then load a known working patch, wait for the samples to load,
and repeat with the window closed. Save, reopen and compare playback with a bounce.
For Audio Units on macOS, report the component ID, app and macOS versions, whether
the window opened, and which step first produced sound. Keep the full scan table private.

## Not covered yet

- A plugin's own saved state. `soundcraft-cli` saves the values of its settings; the app also saves
  what the plugin hands it, such as a loaded sample.
- Broken numbers in a bounce: the mixer takes out a plugin that puts out NaN or infinity, and a bounce doesn't
  say so. The effect then shows as `unchanged` and the instrument as `silent`. Plays does say it.
- What a plugin's window looks like, and using it: it is only opened and closed.
- Several outputs, side-chain inputs, a delay that changes while playing.
- More than one setting, presets, and channel layouts other than stereo.

## Computers to cover before a release

One of each: macOS on Apple silicon and on Intel (both with the signed build), Windows x64, Linux on
X11 and on Wayland. The signed build is the one inside the app, since the one the command builds isn't signed: on macOS add
`--cli /Applications/SoundCraft.app/Contents/MacOS/soundcraft-cli`; the app beside it is then used too. This needs a release after
0.21.0: that app has no `soundcraft-cli` inside, and its separate CLI lacks commands the run uses.
Nightly apps have none inside either. On each, by kind and not by brand:

1. an open-source plugin that ships as CLAP and VST3 (and AU on macOS);
2. a free effect and a free instrument;
3. one that asks for a licence when it loads, and one with copy protection;
4. a file that holds many plugins;
5. an instrument with several outputs, and a compressor with a side-chain input;
6. one whose delay depends on a setting (a linear-phase equalizer, a limiter that looks ahead);
7. a sampler with a large library.

## Results

A computer's own table stays there: it lists what somebody has installed. An empty one, to fill in by
hand where the command can't run:

| Plugin | Maker | Version | Format | Loads | Sound | Repeats | Setting | Reopens | Delay left | Plays | Window |
|---|---|---|---|---|---|---|---|---|---|---|---|
| | | | | | | | | | | | |

The plugins this repository builds for its tests, on Linux x64 without a sound device (`CLAP_PATH` and
`VST3_PATH` naming the folders they were copied to, and `--only soundcraft`). The four that don't load have
more inputs than SoundCraft takes, on purpose:

| Plugin | Maker | Version | Format | Loads | Sound | Repeats | Setting | Reopens | Delay left | Plays | Window |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Fixture Any Layout | SoundCraft tests | 1.2.3 | vst3 | yes | yes | yes | none | same | none | yes, without a device | none |
| Fixture Echo | SoundCraft tests | 1.2.3 | vst3 | yes | yes | yes | none | same | none | yes, without a device | none |
| Fixture Gain | SoundCraft tests | 1.0.0 | clap | yes | yes | yes | heard | same | none | yes, without a device | yes |
| Fixture Gain | SoundCraft tests | 1.2.3 | vst3 | yes | yes | yes | heard | same | none | yes, without a device | yes |
| Fixture Menu Search Isolation Synth A | SoundCraft tests | 1.0.0 | clap | yes | yes | yes | heard | same | – | yes, without a device | none |
| Fixture Menu Search Isolation Synth B | SoundCraft tests | 1.0.0 | clap | yes | yes | yes | heard | same | – | yes, without a device | none |
| Fixture Mono In | SoundCraft tests | 1.0.0 | clap | yes | yes | yes | heard | same | can't tell | yes, without a device | yes |
| Fixture Mono In | SoundCraft tests | 1.2.3 | vst3 | yes | yes | yes | none | same | can't tell | yes, without a device | none |
| Fixture Synth | SoundCraft tests | 1.0.0 | clap | yes | yes | yes | heard | same | – | yes, without a device | none |
| Fixture Synth | SoundCraft tests | 1.2.3 | vst3 | yes | yes | yes | none | same | – | yes, without a device | none |
| Fixture Wide 16x64 | SoundCraft tests | 1.0.0 | clap | yes | yes | yes | not heard | same | can't tell | yes, without a device | yes |
| Fixture Wide 16x64 | SoundCraft tests | 1.2.3 | vst3 | yes | yes | yes | none | same | can't tell | yes, without a device | none |
| Fixture Wide 17 ports | SoundCraft tests | 1.0.0 | clap | no: clap:org.soundcraft.test.wide17ports: CLAP processing: 17 audio input ports (at most 16 supported) | – | – | – | – | – | – | – |
| Fixture Wide 32 buses | SoundCraft tests | 1.2.3 | vst3 | yes | yes | yes | none | same | can't tell | yes, without a device | none |
| Fixture Wide 65 buses | SoundCraft tests | 1.2.3 | vst3 | no: vst3:5C0A1D04111122223333444455556666: VST3 processing: 65 audio input buses (at most 64 supported) | – | – | – | – | – | – | – |
| Fixture Wide 65 channels | SoundCraft tests | 1.0.0 | clap | no: clap:org.soundcraft.test.wide65ch: CLAP processing: audio input port 0 has 65 channels (at most 64 supported) | – | – | – | – | – | – | – |
| Fixture Wide 65 channels | SoundCraft tests | 1.2.3 | vst3 | no: vst3:5C0A1D05111122223333444455556666: VST3 processing: audio input bus 0 has 65 channels (at most 64 supported) | – | – | – | – | – | – | – |
