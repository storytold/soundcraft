# Attribution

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

The linked AIFF tests in `crates/engine/tests/it/aaf_import.rs` generate AAF documents
and PCM files with silence, channel markers and a 1 kHz test tone. The replacement tests in
`crates/engine/src/io/managed.rs` encode silence as WAV and AIFF-C. The SoundCraft
contributors generate these files in temporary directories with `craft-aaf` and
`craft-audio` (MIT OR Apache-2.0). They use no production media.

The CLI test `run_imports_a_midi_file_and_bounces_audible_wav` in
`apps/soundcraft-cli/tests/it/behaviour.rs` writes an original Standard MIDI File fixture at
runtime. The SoundCraft contributors encoded a single quarter-note middle C by hand in format 0
(MIT OR Apache-2.0).

The loopback measurement and its tests use three original binary sequences generated
by the SoundCraft contributors in `crates/playback/src/loopback/measure.rs` from a
fixed seed (MIT OR Apache-2.0). No recording is bundled.

## Fonts

Interface text draws in Inter Regular and SemiBold (The Inter Project Authors, OFL-1.1), subsets that
the `craft-ui` crate embeds; craft-libs' `ATTRIBUTION.md` gives their source. Monospace text draws in
JetBrains Mono (The JetBrains Mono Project Authors, OFL-1.1, unmodified) in a build made with
`CRAFT_FONTS_DIR` set to a [`storytold/craft-fonts`](https://github.com/storytold/craft-fonts) checkout
that has it; craft-fonts' `ATTRIBUTION.md` gives its source. Neither file is in this repository.

The one font file here is for the web build, and for native builds with the `bundled-han` feature.
Behind these faces are the default fonts shipped inside the `egui` crate (Ubuntu-Light: Ubuntu Font
Licence 1.0; Hack: MIT; Noto Emoji: OFL-1.1; emoji-icon-font: MIT) and, at runtime, the operating
system's own UI fonts when available (never redistributed).

The browser cannot reach the operating system's fonts, and egui's bundled faces carry no Han
glyphs, so a Simplified Chinese interface would draw boxes. `assets/fonts/NotoSansSC-SoundCraftSubset.ttf`
is therefore compiled into the web build (`crates/ui-egui/src/fonts.rs`): a subset of the
Noto Sans SC variable font, pinned at weight 400 and reduced with fontTools to the UI glyph set
(the zh-Hans catalog, GB 2312 level-1 common characters, ASCII, Latin-1 letters and the UI's
punctuation, arrows and triangles; about 1.1 MiB). It is SIL Open Font License 1.1 — see
`assets/fonts/OFL.txt`. Native builds embed it only with the `bundled-han` feature.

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
| `docs/brand/artcraft-logo.svg` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms (`docs/brand/LICENSE-brand.txt`) |
| `docs/brand/artcraft-logo.png` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms |
| `docs/brand/artcraft-logo-white.svg` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms |
| `docs/brand/artcraft-logo-white.png` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms |
| `docs/brand/artcraft-mark.svg` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms |
| `docs/brand/artcraft-mark.png` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms |
| `docs/brand/artcraft-mark-black.svg` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms |
| `docs/brand/artcraft-mark-black.png` | ArtCraft Team | ArtCraft brand assets | ArtCraft brand terms |
| `assets/fonts/NotoSansSC-SoundCraftSubset.ttf` | Google LLC / Noto Project Authors | Noto Sans SC variable font, subset to the UI glyph set and pinned at weight 400 (generated with fontTools by `docs/i18n/tools/subset_web_font.py`) | SIL Open Font License 1.1 (`assets/fonts/OFL.txt`) |
| `assets/fonts/OFL.txt` | Noto Project Authors / SIL | SIL Open Font License 1.1 text | OFL-1.1 |
| `assets/app-icon/icon.svg` | SoundCraft contributors | original (hand-placed SVG paths; placeholder app icon) | MIT OR Apache-2.0 |
| `assets/skins/` (all files) | SoundCraft contributors | original (knobs, faceplates, wear, needle meter, lever, lamps and screws of the EQ 7-Band, EQ 1-Band, Compressor, Expander/Gate, De-Esser, Mod Delay, Reverb and Convolution Reverb windows' looks; 3D knobs and textures made by our own scripts, no photos) | MIT OR Apache-2.0 |
| `packaging/macos/dmg/` (all files) | @XusBadia | original (macOS DMG window background and layout, from the app icon; see `packaging/macos/dmg/README.md`) | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-1024.png` | SoundCraft contributors | original, rendered from `icon.svg` | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-macos-512.png` | SoundCraft contributors | original, rendered from `icon.svg` | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft.icns` | SoundCraft contributors | original, rendered from `icon.svg` | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft.ico` | SoundCraft contributors | original, rendered from `icon.svg` | MIT OR Apache-2.0 |
| `assets/app-icon/hicolor/` | SoundCraft contributors | original, rendered from `icon.svg` (16–512 px PNGs and the scalable SVG) | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-nightly.png` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-nightly-macos-512.png` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-nightly.icns` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `assets/app-icon/soundcraft-nightly.ico` | SoundCraft contributors | original, rendered from `icon.svg` with the Nightly badge | MIT OR Apache-2.0 |
| `docs/images/` | SoundCraft contributors | screenshots of SoundCraft rendered from the synthesised demo session | MIT OR Apache-2.0 |

## Polish interface catalog

`crates/ui-egui/locales/pl/mod.rs` contains original AI-assisted translations (OpenAI ChatGPT)
from SoundCraft's own English source and reference menu keys, under MIT OR Apache-2.0. No other
product's translated strings or assets were consulted. @wojko6 personally reviewed the original 1,662 Polish entries and, as recorded in `c57889d`, the later Polish translation of the Russian language-selector label as a native Polish speaker. The follow-up adds nine missing display labels and corrects six existing Polish values (1,672 entries in total); these changes are AI-assisted (OpenAI ChatGPT) and were personally reviewed by @wojko6, a native Polish speaker, on 2027-01-02. The reciprocal Russian translation is AI-assisted and has not received a separate native Russian-speaker review. Maintainer review and full application testing are pending.

## Code

CleanQ, the 24-band dynamic EQ (`crates/dsp/src/plugins/cleanq.rs`, `crates/dsp/src/plugins/cleanq/`,
`crates/ui-egui/src/panels/cleanq_editor.rs` and `crates/ui-egui/src/panels/cleanq_editor/`), is
@s0lidr0ck's own work. They wrote it in their own repository, s0lidr0ck/FreeDAWm (at `fbe3471`), and
contribute it here under Apache-2.0 OR MIT. It is not taken from another product.

Drum Kit (`crates/dsp/src/plugins/drum_kit.rs`) is ported, with changes, from the drum machine
instrument by @s0lidr0ck in https://github.com/s0lidr0ck/FreeDAWm (at `63d967bd`), MIT OR
Apache-2.0. Copyright (c) 2026 FireStation (the FreeDAWm owner) and the FreeDAWm contributors. No
samples are included.

## FreeBSD audio

The FreeBSD build uses [Storytold’s CPAL 0.18.2 fork](https://github.com/storytold/cpal/tree/46a1628163deed5c3304e042897cf061df6e6ab1) (Apache-2.0) with the [pulseaudio 0.3.2 client](https://crates.io/crates/pulseaudio/0.3.2) (MIT). Its licence is in `NOTICE`.

## Audio thread priority

Linux builds use [thread-priority 3.1.1](https://crates.io/crates/thread-priority/3.1.1) by Victor Polevoy (MIT) to ask for realtime priority. Its licence is in `NOTICE`.

## Stop signals

The command line on Linux, macOS and FreeBSD uses [signal-hook 0.4.6](https://crates.io/crates/signal-hook/0.4.6) by Michal Vaner and Thomas Himmelstoss (MIT OR Apache-2.0) to stop and save when it was started with `nohup`. Its licence is in `NOTICE`.

## Captured amps

The Captured Amp (`crates/dsp/src/plugins/captured_amp.rs`) plays `.nam` files with [nam-rs 0.5.1](https://crates.io/crates/nam-rs/0.5.1) (MIT), which ports code from Neural Amp Modeler by Steven Atkinson and NeuralAudio by Mike Oliphant (both MIT). The licence and their notices are in `NOTICE`. No amp files are included: each one a user loads has its own terms.
