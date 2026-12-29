# The plug-in pack

The desktop app offers free plug-ins by other authors in place of its built-in effects, in Audio Processing › Built-in
Plugins, in the insert and instrument menus and in the plug-in panels. They are listed in `crates/engine/src/pack.rs`.

- **Nothing of them is compiled into the app**, and only what changes them is in this repository. They are files the CLAP and VST3 hosts load, from
  the folder `plug-ins` beside the app (or up to three folders above it, where a build of the source has it), or from the
  system's plug-in folders. The folder is not tracked by git.
- **Licences.** The seventeen "Open …" plug-ins (<https://github.com/hamelatoire-plugins>) are GPL-3.0-or-later: a copy
  that is passed on comes with its licence text and a way to its source.
- **Daft Mug is built in.** Its author, who owns Orion-Studio, has it in the app itself: the engine is
  `crates/dsp/src/plugins/daft_mug`, a Rust version of the engine of <https://github.com/Tigroufou29/daft_mug> with the
  same parameters and the same sound (nothing of JUCE is in it), and the window `crates/ui-egui/src/panels/daft_mug`. The
  samples are saved with the session. It reads and writes the plug-in's presets and kits (`.dmpad`, `.dmkit`). The
  plug-in's assistant is not in it. A session that used the VST3 still opens with the VST3.
- **Orion Guitar**, in the menu Guitar, is built in: the effects of Soundshed Guitar
  (<https://github.com/webprofusion/soundshed-guitar>) are compiled from `crates/guitar` (AGPL-3.0; see that crate's README
  for what this means for a copy of the app that is passed on). Its window is this app's own, and nothing of Soundshed's
  online services is in it. Its name and logo aren't ours to use, so the rig has another name.
- **Valvra**, the preamp of each mixer strip, is built in: its models are compiled from `crates/valvra` (GPL-3.0; see that
  crate's README for what this means for a copy of the app that is passed on).
- **They are changed for Orion-Studio** by `packaging/plug-ins/orion.py`: Orion-Studio's logo and a name without "Open" in
  their windows, and no check for updates. Their sound, ids, presets folders and authors stay. To build them: clone the
  seventeen projects in one folder, run the script, and build each with
  `cargo build --release --lib` (`-Zbuild-std --target x86_64-pc-windows-gnu` for Windows from Linux); the library, renamed
  to `.clap`, goes in the folder `plug-ins`.
- **The built-in effects** they replace are no longer offered, but are still there: sessions that use them sound as they
  did, and clip effects and the console color use some of them. RELAY, the utilities, dither and the built-in
  instruments are still offered.
- Without the desktop app's call to `pack::use_pack` (the web build, tests, the CLI) the built-in ones are offered.
