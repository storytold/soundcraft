# Attribution

Orion-Studio is a modified version of [SoundCraft](https://github.com/storytold/soundcraft) by the ArtCraft
team and the SoundCraft contributors. The assets below come from SoundCraft.

Every asset bundled with or committed to SoundCraft is listed here with its author, source and
license. `cargo xtask assets` fails CI when a tracked asset file has no row.

**Rule:** no Avid, Pro Tools, Adobe or other proprietary icons, images, sounds or presets — ever.
Assets must be original, public domain (CC0) or permissively licensed. See `AGENTS.md`.

## Icons

All UI icons (tools, transport, track buttons) are drawn procedurally in
`crates/ui-egui/src/icons.rs` by the SoundCraft contributors (MIT OR Apache-2.0). No UI icon image
files are used. The app icon (`assets/app-icon/`, a singing nightingale drawn as original SVG by
the SoundCraft contributors) is listed under Files below.

## Audio

The demo session's audio (drums, bass, pad) and its MIDI parts are synthesised in code in
`crates/engine/src/demo.rs` by the SoundCraft contributors (MIT OR Apache-2.0). No sample files
are bundled.

The CLI test `run_imports_a_midi_file_and_bounces_audible_wav` in
`apps/soundcraft-cli/tests/it/behaviour.rs` writes an original Standard MIDI File fixture at
runtime. The SoundCraft contributors encoded a single quarter-note middle C by hand in format 0
(MIT OR Apache-2.0).

## Fonts

SoundCraft ships one font file, for the web build only. Everything else is the default fonts
shipped inside the `egui` crate (Ubuntu-Light: Ubuntu Font Licence 1.0; Hack: MIT; Noto Emoji:
OFL-1.1; emoji-icon-font: MIT) and, at runtime, the operating system's own UI fonts when available
(never redistributed).

The browser cannot reach the operating system's fonts, and egui's bundled faces carry no Han
glyphs, so a Simplified Chinese interface would draw boxes. `assets/fonts/NotoSansSC-SoundCraftSubset.ttf`
is therefore compiled into the web build alone (`crates/ui-egui/src/fonts.rs`): a subset of the
Noto Sans SC variable font, pinned at weight 400 and reduced with fontTools to the UI glyph set
(the zh-Hans catalog, GB 2312 level-1 common characters, ASCII, Latin-1 letters and the UI's
punctuation, arrows and triangles; about 1.1 MiB). It is SIL Open Font License 1.1 — see
`assets/fonts/OFL.txt`. Native builds never embed it and keep drawing with system fonts.

## Bundled egui font icons

These dependency fonts are embedded by the pinned egui font definitions; no font file is added
here. The subset uses default_fonts; the parent face uses monochrome_emoji_fonts.

| Asset | Author | Source | Licence |
|---|---|---|---|
| `epaint_default_fonts/fonts/egui-icons.ttf` | John Slegers (emoji-icon-font) | https://github.com/storytold/egui/blob/6d518fc799681571963842f95b55a6b68431b15a/crates/epaint_default_fonts/fonts/egui-icons.txt; original https://github.com/jslegers/emoji-icon-font | MIT (complete copyright and permission text in NOTICE) |
| `epaint_default_fonts/fonts/emoji-icon-font.ttf` | John Slegers | https://github.com/storytold/egui/blob/6d518fc799681571963842f95b55a6b68431b15a/crates/epaint_default_fonts/fonts/emoji-icon-font-mit-license.txt; original https://github.com/jslegers/emoji-icon-font | MIT (complete copyright and permission text in NOTICE) |

## Files

| Path | Author | Source | License |
|---|---|---|---|
| `assets/console/` (all files) | Images de fader, de bouton et de potard | fournies par le propriétaire d'Orion-Studio (declic29), détourées | Orion-Studio |
| `assets/daft_mug/` (all files) | Fond et logo de Daft Mug, Oxy Gen Prod. | fournis par leur auteur, propriétaire d'Orion-Studio (<https://github.com/Tigroufou29/daft_mug>), réduits | Orion-Studio |
| `crates/engrave/cpp/verovio/data/fonts/` (all files) | Leipzig (RISM Digital Center), Bravura (Steinberg Media Technologies), Tinos (Steve Matteson) | <https://github.com/rism-digital/verovio>, version 6.5.0 | SIL Open Font License 1.1 (`crates/engrave/cpp/verovio/data/fonts/Tinos-OFL.txt`; the music fonts name it in themselves) |
| `assets/dashboard/` (all files) | Nom d'Orion Studio | tiré du modèle fourni par le propriétaire d'Orion-Studio (declic29) | Orion-Studio |
| `assets/intro/` (all files) | Animation d'ouverture : fond, emblème et nom | images fournies par le propriétaire d'Orion-Studio (declic29) | Orion-Studio |
| `assets/relay/relay-256.png` | Logo de RELAY | fourni par le propriétaire d'Orion-Studio (declic29) | Orion-Studio |
| `assets/fonts/NotoSansSC-SoundCraftSubset.ttf` | Google LLC / Noto Project Authors | Noto Sans SC variable font, subset to the UI glyph set and pinned at weight 400 (generated with fontTools by `docs/i18n/tools/subset_web_font.py`) | SIL Open Font License 1.1 (`assets/fonts/OFL.txt`) |
| `assets/fonts/OFL.txt` | Noto Project Authors / SIL | SIL Open Font License 1.1 text | OFL-1.1 |
| `assets/app-icon/orion-logo.png` | Logo d'Orion-Studio | fourni par le propriétaire d'Orion-Studio (declic29) | Orion-Studio |
| `assets/app-icon/icon.svg` | Orion-Studio | rendered from `orion-logo.png` by `packaging/icons.py` | Orion-Studio |
| `packaging/macos/dmg/` (all files) | @XusBadia | original (macOS DMG window background and layout, from the app icon; see `packaging/macos/dmg/README.md`) | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-1024.png` | Orion-Studio | rendered from `orion-logo.png` by `packaging/icons.py` | Orion-Studio |
| `assets/app-icon/soundcraft-macos-512.png` | Orion-Studio | rendered from `orion-logo.png` by `packaging/icons.py` | Orion-Studio |
| `assets/app-icon/soundcraft.icns` | Orion-Studio | rendered from `orion-logo.png` by `packaging/icons.py` | Orion-Studio |
| `assets/app-icon/soundcraft.ico` | Orion-Studio | rendered from `orion-logo.png` by `packaging/icons.py` | Orion-Studio |
| `assets/app-icon/hicolor/` | Orion-Studio | rendered from `orion-logo.png` by `packaging/icons.py` | Orion-Studio |
| `assets/app-icon/soundcraft-nightly.png` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-nightly-macos-512.png` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-nightly.icns` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-nightly.ico` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `docs/images/` | Orion-Studio | captures de l'application avec le morceau de démonstration de SoundCraft (synthétisé), et bannière tirée de `assets/intro/` | Orion-Studio |

## Code

CleanQ, the 24-band dynamic EQ (`crates/dsp/src/plugins/cleanq.rs`, `crates/dsp/src/plugins/cleanq/`,
`crates/ui-egui/src/panels/cleanq_editor.rs` and `crates/ui-egui/src/panels/cleanq_editor/`), is
@s0lidr0ck's own work. They wrote it in their own repository, s0lidr0ck/FreeDAWm (at `fbe3471`), and
contribute it here under Apache-2.0 OR MIT. It is not taken from another product.

## ARA

`crates/vst3-host/src/ffi/ara_host/api.rs` declares the C interface of ARA Audio Random Access 2 in Rust, after the header
`ARAInterface.h` of the [ARA SDK](https://github.com/Celemony/ARA_API), copyright Celemony Software GmbH, Apache-2.0.
No file of the SDK is included. ARA is a trademark of Celemony Software GmbH.

## FreeBSD audio

The FreeBSD build uses [Storytold’s CPAL 0.18.2 fork](https://github.com/storytold/cpal/tree/46a1628163deed5c3304e042897cf061df6e6ab1) (Apache-2.0) with the [pulseaudio 0.3.2 client](https://crates.io/crates/pulseaudio/0.3.2) (MIT). Its licence is in `NOTICE`.

## Audio thread priority

Linux builds use [thread-priority 3.1.1](https://crates.io/crates/thread-priority/3.1.1) by Victor Polevoy (MIT) to ask for realtime priority. Its licence is in `NOTICE`.
