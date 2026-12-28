# The plug-in pack

The desktop app offers free plug-ins by other authors in place of its built-in effects, in Audio Processing › Built-in
Plugins, in the insert and instrument menus and in the plug-in panels. They are listed in `crates/engine/src/pack.rs`.

- **Nothing of them is in this repository or compiled into the app.** They are files the CLAP and VST3 hosts load, from
  the folder `plug-ins` beside the app (or up to three folders above it, where a build of the source has it), or from the
  system's plug-in folders. The folder is not tracked by git.
- **Licences.** The fifteen "Open …" plug-ins (<https://github.com/hamelatoire-plugins>) are GPL-3.0-or-later: a copy
  that is passed on comes with its licence text and a way to its source. Daft Mug
  (<https://github.com/Tigroufou29/daft_mug>) is all rights reserved, free for non-commercial use only: its licence
  doesn't allow it in a paid product or service without its author's written agreement.
- **To update:** take `<name>-plugins-windows.zip` (or `-linux.zip`, `-macos-universal.zip`) from the latest release of
  each project and put its `.clap` in the folder. Daft Mug has an installer.
- **The built-in effects** they replace are no longer offered, but are still there: sessions that use them sound as they
  did, and clip effects and the console color use some of them. RELAY, the utilities, dither and the built-in
  instruments are still offered.
- Without the desktop app's call to `pack::use_pack` (the web build, tests, the CLI) the built-in ones are offered.
