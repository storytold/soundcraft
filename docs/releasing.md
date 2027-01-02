# Releasing SoundCraft

Every push to the `release` branch runs `.github/workflows/release.yml`. The workflow builds
signed installers for macOS, Windows, Linux, FreeBSD and the web, then creates or updates a
**draft** GitHub Release named `SoundCraft v<version>`. Nobody sees a draft until a maintainer
publishes it.

This file describes how SoundCraft is released.
User-facing names say **SoundCraft**. Files, binaries and ids stay lowercase
(`soundcraft-<version>-<platform>-<arch>.<ext>`, `ai.storyteller.soundcraft`).

## Cutting a release

1. **Bump the version** on `main`. The only place it lives is `[workspace.package] version` in
   the root `Cargo.toml`; the app reads it from `CARGO_PKG_VERSION` (*About SoundCraft*,
   `soundcraft --version`, `soundcraft-cli --version`).

   ```sh
   cargo xtask version                 # prints the current version, e.g. 0.1.0
   cargo xtask version set 0.2.0       # or 0.2.0-rc.1; updates Cargo.toml and Cargo.lock
   ```

   Commit the change (`Cargo.toml` + `Cargo.lock`) through the normal review flow.
2. **Merge `main` into `release`** (or fast-forward it) and push. The workflow starts by itself.
3. **Wait for the draft.** After about 30 to 60 minutes (notarization and the FreeBSD VM are the
   slow parts), the Releases page has a draft `SoundCraft v0.2.0`, tagged `v0.2.0` on the pushed
   commit, with every artifact and `SHA256SUMS.txt`. The notes are generated from the merged PRs.
4. **Check it.** Download an installer or two and look at the job summaries. Any `::warning::`
   there means a signing secret was missing and that artifact is unsigned.
5. **Publish** the draft in the GitHub UI. Publishing creates the `v0.2.0` tag. Versions with a
   pre-release suffix (`-rc.1`) are marked as pre-releases.

Pushing to `release` again before you publish rebuilds the same draft and replaces its assets.
After the draft is published, the workflow refuses to touch that version again, so bump it first.

**Test runs:** *Actions → Release → Run workflow* runs the whole pipeline by hand. The optional
`version` input (such as `0.2.0-rc.1`) overrides `Cargo.toml` for that run only. The jobs apply it
with `cargo xtask version set` before building, so the binaries report it too. Only the signing
jobs (macOS, Windows), the Flatpak job (it signs the bundle) and the draft-release job use the
`release` environment, which only the `release` branch can use. On any other branch the run is a
dry run: Linux, Flatpak, FreeBSD and web build and are checked, the signing jobs are refused, no
Flatpak signing key is available (the bundle is built unsigned, with a warning) and no release is
drafted.

## What gets built

| Platform | Artifacts | Built on |
|---|---|---|
| macOS 11+ (Apple silicon, Intel, and universal) | `soundcraft-<v>-macos-<arch>.dmg`, `soundcraft-cli-<v>-macos-<arch>.zip` | `macos-15` |
| Windows 10+ x64 | `soundcraft-<v>-windows-x64.msi`, `soundcraft-<v>-windows-x64-portable.zip` | `windows-latest` |
| Windows 10+ x86 (32-bit) | `soundcraft-<v>-windows-x86.msi`, `soundcraft-<v>-windows-x86-portable.zip` | `windows-latest` |
| Windows 11 ARM64 | `soundcraft-<v>-windows-arm64.msi`, `soundcraft-<v>-windows-arm64-portable.zip` | `windows-latest` (cross-compiled; `windows-arm64.yml` installs and runs it on ARM64) |
| Linux x86_64 | `soundcraft-<v>-linux-x86_64.{AppImage,deb,rpm,tar.gz}` | `ubuntu-22.04` |
| Linux aarch64 | `soundcraft-<v>-linux-aarch64.{AppImage,deb,rpm,tar.gz}` | `ubuntu-22.04-arm` |
| Linux riscv64 | `soundcraft-<v>-linux-riscv64.tar.gz` (glibc 2.39+) | `ubuntu-24.04` (cross-compiled; CLI smoke-tested under QEMU) |
| AppImage updates | `soundcraft-<v>-linux-{x86_64,aarch64}.AppImage.zsync` | with the AppImage |
| Flatpak x86_64, aarch64 | `soundcraft-<v>-linux-{x86_64,aarch64}.flatpak` | `ubuntu-24.04`, `ubuntu-24.04-arm` (repackages the Linux tarball) |
| FreeBSD 15.1+ x86_64 | `soundcraft-<v>-freebsd-x86_64.tar.gz` (a `/usr/local` tree) | FreeBSD 15.1 release target on `ubuntu-latest` |
| Web | `soundcraft-web-<v>.zip` (static site; see [`packaging/web/README.md`](../packaging/web/README.md)) | `ubuntu-latest` |

For macOS, `<arch>` is `aarch64` for Apple silicon, `x86_64` for Intel, or `universal` during the transition.

The from-source Flatpak manifest (`packaging/linux/flatpak/ai.storyteller.soundcraft.yml`) is
kept ready for a Flathub submission; the release's `.flatpak` bundles come from
`ai.storyteller.soundcraft.bundle.yml` (see Linux below).

### Audio libraries

SoundCraft plays and records through [cpal](https://github.com/RustAudio/cpal): CoreAudio on
macOS, WASAPI on Windows, ALSA on Linux (PulseAudio and PipeWire through their ALSA plugins),
PulseAudio on FreeBSD, and WebAudio in the browser. Two more hosts are opt-in
cargo features of `apps/soundcraft` (`soundcraft_playback::host`): native PipeWire (`pipewire`),
which is then the automatic choice on Linux when it is running, and JACK (`jack`):
`cargo run --release -p soundcraft --features jack,pipewire`. A build without them still reaches
PipeWire, through its ALSA plugin: Setup › Playback Engine then offers ALSA as the only audio
system, with "PipeWire Sound Server" among its devices.

**Release builds do not include the JACK and PipeWire hosts.** They need extra headers and
libclang at build time (below), and the release jobs install their build packages in the shared
`storytold/craft-common-actions` workflow (`install-linux-deps`, `install-riscv64-cross`), which
has none of them. Shipping the hosts takes, in order: those packages in the shared actions (also
for the aarch64 runner and the riscv64 cross build); the two features made default in
`apps/soundcraft/Cargo.toml`; `--no-default-features` in the FreeBSD package and the from-source
Flatpak manifest; and the PipeWire library among the dependencies in `packaging/linux/nfpm.yaml`, under each
format's own package name (`libpipewire-0.3-0` for the `.deb`, `pipewire-libs` for the `.rpm`). Note that a
binary with the `pipewire` feature links `libpipewire-0.3.so.0`, so the AppImage and the tarball
would no longer start on a machine without PipeWire; `jack` has no such cost (libjack is loaded
at runtime when present). The release `.flatpak` is that same tarball repackaged, with no Rust
build of its own, so `--no-default-features` in the from-source manifest does not reach it: it
would carry the PipeWire-linked binary. Before the features become default, either the Linux job
builds a second tarball without them for the bundle, or the bundle manifest provides
`libpipewire-0.3.so.0` and a way to the PipeWire socket (the manifests grant only
`--socket=pulseaudio` today).

- **Linux** builds need the ALSA headers (`libasound2-dev` and `pkg-config` on Ubuntu). The binary
  links `libasound.so.2`, so the `.deb` depends on `libasound2 | libasound2t64` and the `.rpm` on
  the library itself (`libasound.so.2()(64bit)`), which Fedora and openSUSE package under different
  names; the AppImage and tarball expect it on the host (every desktop distro has it).
- **Linux, `jack` feature** (`--features jack`): needs the JACK headers at build time (`libjack-jackd2-dev` on Ubuntu,
  `pipewire-jack-audio-connection-kit-devel` or `jack-audio-connection-kit-devel` on Fedora).
  `libjack.so.0` is loaded at runtime, not linked: without it the JACK host is simply not offered.
  With PipeWire's JACK library installed, JACK clients land in the PipeWire graph.
- **Linux, `pipewire` feature** (`--features pipewire`): needs the PipeWire headers and libclang at build time
  (`libpipewire-0.3-dev libclang-dev` on Ubuntu, `pipewire-devel clang-devel` on Fedora), and the
  binary then links `libpipewire-0.3.so.0`, so a package built this way must depend on it.
- **Windows, `asio` feature** (`--features asio`): cpal's ASIO host. The build needs LLVM/Clang
  (`LIBCLANG_PATH`) and the Steinberg ASIO SDK, which the build downloads unless `CPAL_ASIO_DIR`
  points at a copy. The SDK is Steinberg's, under its own licence: read it before distributing a
  build with this feature. The release builds do not include it.
- **Windows and macOS, `jack` feature** (`--features jack`): no build dependency; `libjack64.dll`
  / `libjack.0.dylib` is loaded at runtime and the host is offered only when it is found.
- **Choosing the host and devices** (all platforms): Setup › Playback Engine lists the hosts the build has (remembered
  in the UI prefs); a host named with `--audio-host <id>` or `SOUNDCRAFT_AUDIO_HOST` (`pipewire`,
  `jack`, `alsa`) wins over it for that run, and `auto` there lifts that choice, so the dialog's
  applies again (a device applied in such a run is remembered with that host). Default takes the first host with a default device, in the order
  PipeWire, JACK, ALSA on Linux; on macOS and Windows the system host (CoreAudio, WASAPI) first,
  so ASIO and JACK are used when chosen, or when the system host has no default device. A chosen host with no default device (its server is
  not running) falls back to the automatic order. A host that has a device whose stream cannot
  start does not: no other host is tried. When ALSA's own default will not open, its sound servers
  and then each card's default are tried; a device that was chosen has no such fallback. With nothing
  that starts, playback runs on the silent clock. The same
  dialog picks the output and input device of that host. On JACK, a chosen output interface that
  is not there when the stream opens (it was unplugged) leaves playback on the server's default
  output, and one that goes away while the stream is being wired gives the silent clock. A chosen
  input that belongs to another host than the one in use, or a JACK interface that cannot be
  wired to, gives no input and a message, not another device. A JACK server without capture ports
  counts as a host with no default input. JACK does not report an interface that is unplugged
  while its stream runs: the output is silent, or the input records silence, until *Reconnect
  audio device*, and SoundCraft does not say so yet.
- **FreeBSD** playback and recording need a running PulseAudio-compatible server. If the
  output device cannot open, the transport continues using its silent clock.
- **Flatpak**: alsa-lib and its PulseAudio plugin come with the freedesktop runtime; the
  manifests grant `--socket=pulseaudio` (PipeWire's pulse server answers on it). No raw ALSA
  devices and no JACK: SoundCraft doesn't use either.
- **Web**: browsers start audio only after a user gesture, so the first click in the page may be
  needed before sound plays. The web build has no recording.

### macOS

`packaging/macos/package.sh` builds `aarch64-apple-darwin` and `x86_64-apple-darwin` with
`MACOSX_DEPLOYMENT_TARGET=11.0`, joins them with `lipo`, and assembles `SoundCraft.app`:

- `Info.plist` is generated from `Info.plist.in`. The bundle id is `ai.storyteller.soundcraft`.
  It declares the `.scraft` session type (`ai.storyteller.soundcraft.session`, MIME
  `application/x-soundcraft-session`, role Editor, rank Owner) and lists WAV, AIFF/AIFC, FLAC,
  MP3 and MIDI as Viewer/Alternate, so SoundCraft appears under *Open With* without taking over
  the default player. `NSMicrophoneUsageDescription` explains the recording prompt.
- **Signing** goes inside-out with the hardened runtime and a secure timestamp. The executable is
  signed first, then the bundle. There's no `--deep` on the final signature. `entitlements.plist`
  holds three exceptions: `com.apple.security.device.audio-input`, without which the hardened
  runtime blocks recording; `com.apple.security.cs.disable-library-validation`, without which
  `dlopen` refuses every third-party VST3/CLAP/AU bundle (signed by another Team ID); and
  `com.apple.security.cs.allow-unsigned-executable-memory`, without which plugin runtimes that
  create executable memory without `MAP_JIT` (UADx/PACE) are killed at load. The CLI is signed
  with the same entitlements because it hosts plugins too.
- **Notarization:** the app is zipped and sent with `xcrun notarytool submit --wait`, then the
  ticket is stapled to the app. The app goes on a DMG (`hdiutil`, with an `Applications` link).
  The DMG is signed, notarized and stapled too.
  Its Finder window (background, icon size and positions) comes from
  [`packaging/macos/dmg/`](../packaging/macos/dmg/README.md), and its volume is named `SoundCraft`
  without the version, which the window's background needs; the DMG file name keeps the version.
- **CLI:** the universal `soundcraft-cli` is signed with the hardened runtime, zipped and
  notarized.

Locally, without certificates, the script signs ad-hoc (`codesign -s -`) and skips notarization:

```sh
packaging/macos/package.sh                    # universal; needs both rustup targets
packaging/macos/package.sh --arch aarch64     # quicker, host-only
open dist/release/soundcraft-*-macos-*.dmg
```

### Windows

`packaging/windows/package.ps1 -Arch x64|x86|arm64` builds with `-C target-feature=+crt-static`
(in `CARGO_TARGET_<TRIPLE>_RUSTFLAGS`, so host build scripts aren't affected), so neither the MSI
nor the portable zip needs the Visual C++ redistributable.

- `apps/soundcraft/build.rs` embeds the icon (`assets/app-icon/soundcraft.ico`) and VERSIONINFO
  with `winresource`, only when targeting Windows. Release packaging sets
  `SOUNDCRAFT_REQUIRE_WINRES=1` so a missing resource compiler fails the build.
- The script checks both PE headers: the machine type matches `-Arch`, `soundcraft.exe` is a GUI
  app (no console window) and `soundcraft-cli.exe` a console app.
- `soundcraft.wxs` (WiX v5) is a dual-scope package (per-user by default into
  `%LOCALAPPDATA%\Programs\ArtCraft\SoundCraft`, per-machine into `Program Files\ArtCraft\SoundCraft` (`Program Files (x86)` for the 32-bit build),
  see `packaging/windows/INSTALLATION.md`) with an advertised Start
  Menu shortcut. SoundCraft becomes the default app for `.scraft` and is listed under *Open with*
  for `.wav`, `.aif`, `.aiff`, `.flac`, `.mp3`, `.mid` and `.midi`. It also registers App Paths
  (Win+R `soundcraft`). The MSI version is the numeric `X.Y.Z`; same-version upgrades let release
  candidates replace each other. The upgrade code `EE53D3E5-D0AE-40F9-808D-9417FDEBF61A` is fixed
  forever.
- **Signing:** `packaging/windows/sign.ps1` signs both `.exe` files and then the `.msi` with
  `signtool` (SHA-256, RFC 3161 timestamp), using a `.pfx` (`WINDOWS_CERTIFICATE*`) if present,
  otherwise Azure Trusted Signing (all six `AZURE_*`), otherwise nothing (a warning).

Locally on Windows: `dotnet tool install -g wix --version 5.0.2`, then
`pwsh packaging/windows/package.ps1 -Arch x64`.

### Linux

`packaging/linux/package.sh` stages one FHS tree and makes every format from it: both binaries,
`ai.storyteller.soundcraft.desktop` (with `MimeType=` for sessions, WAV, AIFF, FLAC, MP3 and
MIDI), hicolor icons from 16 px to 512 px plus a scalable SVG, AppStream metainfo, and a
shared-mime-info file declaring `application/x-soundcraft-session` (`*.scraft`), and
`soundcraft-cli`'s man pages and bash, zsh and fish completions. The `man-and-completions` example,
built with the binaries, writes those; a cross build runs it through `EMULATOR` and leaves them out
without one. The zsh completion is in `/usr/share/zsh/site-functions`, which Fedora's and
openSUSE's zsh read; the `.deb` also links it from `/usr/share/zsh/vendor-completions`, which
Debian's zsh reads instead.

- **AppImage** (maintained `AppImage/appimagetool`, static runtime: no libfuse2 needed). Each
  embeds the update information
  `gh-releases-zsync|storytold|soundcraft|latest|soundcraft-*-linux-<arch>.AppImage.zsync`, and
  the `.zsync` next to it (written when `zsyncmake` from the `zsync` package is installed, as in
  CI) lets AppImageUpdate fetch only the changed blocks of the newest non-pre-release.
- **.deb** and **.rpm** by [nfpm](https://nfpm.goreleaser.com/) from one `nfpm.yaml`; the
  `postinst.sh` hook refreshes the desktop, MIME and icon caches.
- **.tar.gz** for people who manage their own `/opt` or `~/.local`.
- **Flatpak**: the `flatpak` job runs `packaging/linux/flatpak-bundle.sh` on the Linux job's
  tarball (no Rust build) with `flatpak/ai.storyteller.soundcraft.bundle.yml`, then installs the
  bundle and runs `soundcraft-cli --version` in the sandbox. A release build signs the bundle's
  commit with the ArtCraft Linux release key and embeds the public key. Whoever makes a bundle
  chooses the key inside it, so check every bundle you install by hand against the release key,
  downloaded separately:

  1. Download the ArtCraft Linux release key from <https://getartcraft.com/keys/artcraft.asc>.
  2. Run `gpg --show-keys artcraft.asc` and check that the primary fingerprint is
     `2B76741B414AAD6CD33E631213A005C0B9D7C3ED`. If it isn't, stop.
  3. Only if `ai.storyteller.soundcraft` is already installed from an earlier, unsigned bundle:
     turn on verification with that key for the installation's origin, **before** installing the
     first signed bundle over it:
     `flatpak remote-modify --user --gpg-verify --gpg-import=artcraft.asc "$(flatpak info --user --show-origin ai.storyteller.soundcraft)"`.
     Such an origin keeps signature verification off, even when a signed bundle is installed over
     it. Enabling it after that upgrade is not enough, because the upgrade itself was not verified.
  4. Install the bundle, checked against the same key:
     `flatpak install --user --gpg-file=artcraft.asc soundcraft-<v>-linux-<arch>.flatpak`.

  Pass `--gpg-file=artcraft.asc` for every bundle you install by hand, later ones too. Without it
  Flatpak trusts the key inside the bundle, even with verification on, and keeps trusting it
  afterwards. The option also refuses an unsigned bundle, so a release made before bundles were
  signed can't be checked or installed this way. For a system-wide installation, use `--system`
  instead of `--user` in each command.

  Before installing a prerelease bundle, check where an installed SoundCraft came from
  (`flatpak info --user --show-origin ai.storyteller.soundcraft`). If it is the shared ArtCraft
  remote (`artcraft-oci`, or the name you gave it), first run
  `flatpak uninstall --user ai.storyteller.soundcraft`, without `--delete-data` so your data
  stays. The prerelease then gets its own origin. Installed over the shared one, it would empty
  that remote's address, and no ArtCraft app would update from it any more. A Nightly bundle is a
  prerelease too; its app ID is `ai.storyteller.soundcraft.nightly`.

  A stable bundle's origin updates from the ArtCraft OCI repository, but a signed one only when
  the `release` environment variable `LINUX_OCI_SIGNATURES_READY` is `1` (set it once the
  signature service is live). Otherwise it sets no update source: a new installation has none,
  and an existing origin keeps the one it has. A prerelease bundle always sets an empty one. A
  bundle can't give its origin the signature lookaside, so a stable bundle with the update
  source, installed by hand, fails its first update with `no valid signatures` until the lookaside
  is set once. The Launcher will do this itself once it sets the working address; until then set
  it by hand. The lookaside
  needs Flatpak 1.18 or newer (older releases such as Ubuntu 24.04's 1.14 don't accept the option;
  upgrade Flatpak first):
  `flatpak remote-modify --user --signature-lookaside=https://getartcraft.com/oci-signatures "$(flatpak info --user --show-origin ai.storyteller.soundcraft)"`.

  Both manifests use the freedesktop
  25.08 runtime with Wayland/X11, `dri`, PulseAudio and `xdg-music`; other files go through the
  portals. For the VST3 and CLAP hosts they grant `~/.vst3` and `~/.clap` read-only and mount
  Flathub's `org.freedesktop.LinuxAudio.Plugins` extensions (pointed to by `VST3_PATH` and
  `CLAP_PATH`); system plugin folders aren't visible in the sandbox.
  `ai.storyteller.soundcraft.yml` builds from source for Flathub and needs vendored crates
  (`cargo-sources.json` from `flatpak-cargo-generator.py`); the commands are in its header.

Binaries are built on Ubuntu 22.04 and need **glibc ≥ 2.35**. X11, Wayland, xkbcommon, Vulkan
and EGL are loaded at runtime, so the packages declare them as dependencies or recommendations.

Locally (on Linux): install nfpm, then `packaging/linux/package.sh` (or `--formats "deb tar"`).

### FreeBSD

GitHub has no FreeBSD runners, so the `freebsd` job builds inside a FreeBSD 15.1 VM (shared 15.1-STABLE target)
(`vmactions/freebsd-vm`, pinned by commit) and runs `packaging/freebsd/package.sh`, which stages
a `/usr/local`-style tree (binaries, desktop entry, MIME type, metainfo, icons, docs, and
`soundcraft-cli`'s man pages and shell completions) as a
`.tar.gz`. Install with `tar -xzf soundcraft-*-freebsd-x86_64.tar.gz --strip-components 1 -C /usr/local`.
`.github/workflows/freebsd.yml` builds and tests the workspace there on every push to `main`.

### Web

`packaging/web/package.sh` runs `trunk build --release` in `apps/soundcraft-web` (output in
`dist/web`, `public_url = "./"`) and zips the site with sample `_headers` and `.htaccess` files and
the hosting guide. `apps/soundcraft-web` runs the same `SoundApp` as the desktop app on the
synthesised demo session, rendering with wgpu (WebGPU, or WebGL2 with `?webgl`) and playing
through WebAudio.

## Secrets

All secrets live in the repository's **`release` environment** (*Settings → Environments →
release*), restricted to the `release` branch. Only the jobs that sign (macOS, Windows, Flatpak)
and the draft-release job declare `environment: release`; the others get no secrets. Each secret is optional: if one is missing, that platform's artifacts
are unsigned and the run shows a `::warning::`. Scripts never echo secret values; certificates
are written with `umask 077` and deleted in `always()`/`finally` steps.

| Secret | Used for |
|---|---|
| `APPLE_CERTIFICATE` | base64 `.p12` with "Developer ID Application: Learning Machines LLC (DJ6XS33FX8)" |
| `APPLE_CERTIFICATE_PASSWORD` | password for that `.p12` |
| `KEYCHAIN_PASSWORD` | password for the temporary CI keychain (random if unset) |
| `APPLE_ID` | Apple ID used by `notarytool` |
| `APPLE_PASSWORD` | app-specific password for that Apple ID |
| `APPLE_TEAM_ID` | `DJ6XS33FX8` |
| `WINDOWS_CERTIFICATE` / `WINDOWS_CERTIFICATE_PASSWORD` | base64 `.pfx` (unused: Windows uses Azure) |
| `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET` | service principal for Azure Trusted Signing |
| `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_CERT_PROFILE` | Trusted Signing endpoint, account and profile |
| `LINUX_SIGNING_KEY` | ArtCraft Linux release signing subkey: signs the Linux packages and the Flatpak bundle's commit |

`GITHUB_TOKEN` creates the release. Only the final job gets `contents: write`.

## Icons

`assets/app-icon/icon.svg` is the canonical icon: a **placeholder** singing nightingale, drawn as
original SVG in the three-colour icon palette (ink, paper, SoundCraft teal `#14a9c4`); see
`assets/app-icon/README.md`. `packaging/icons.sh` regenerates the 1024 px PNG, the macOS 512 px
window icon, the `.icns`, the `.ico` (packed by `cargo xtask ico`) and the hicolor PNGs from it.
It needs `resvg`, plus `iconutil` on macOS. The outputs are committed, so packaging never needs
those tools. `apps/soundcraft/src/main.rs` sets the runtime window/Dock/taskbar icon from them.

## Checks

`.github/workflows/packaging-lint.yml` runs in seconds on any change to `packaging/`, the
workflows or the icons: actionlint, shellcheck, a PowerShell parse, xmllint (WiX, plists,
AppStream, MIME), `desktop-file-validate`, `appstreamcli validate`, and a check that the two
Flatpak manifests agree on runtime, finish-args and plugin extensions.

## Flatpak OCI images

The release run builds and signs the Flatpak OCI images but pushes no registry tag
(`stage-flatpak-oci: true`, storytold/craft-common-actions#536). Publishing the draft starts the
Release workflow's `flatpak-oci` job, which pushes the staged images to
`ghcr.io/storytold/soundcraft` (`<version>-<arch>` and, for a stable version, `stable-<arch>`), so
nothing reaches Flatpak users while the release is a draft. Publish in the GitHub UI or with `gh`
as yourself: a release published with the workflow's `GITHUB_TOKEN` fires no `release` event. If
the job fails, rerun it, or run the Release workflow by hand on `release` with `flatpak-oci-tag`
set to the tag (`v1.2.3`). The staged images expire with the run's artifacts (90 days by default),
so publish before then, or push to `release` again to rebuild the draft.
