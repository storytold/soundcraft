# Orion-Studio app icon

The constellation of Orion in a double silver ring: `orion-logo.png`, given by the owner of Orion-Studio (declic29).

The logo has no background, so a dark disc is put behind it, and up to 48 px its lines are drawn thicker: otherwise it would
vanish on a light taskbar. `python3 packaging/icons.py` makes all the files below from it (Pillow and cargo are needed).

| File | What it is |
|---|---|
| `orion-logo.png` | The logo as given |
| `soundcraft.ico` | Windows icon (16–256 px), embedded in `soundcraft.exe` and used by the MSI |
| `hicolor/<size>x<size>/apps/ai.storyteller.soundcraft.png` | Linux icon theme, 16–512 px, plus `scalable/`; the 256 px one is also the window and taskbar icon on Windows |
| `icon.svg` | The 512 px picture in an SVG |
| `soundcraft-1024.png` | 1024 px render |
| `soundcraft-macos-512.png`, `soundcraft.icns` | macOS, with Apple's margin |

The `soundcraft-nightly…` files are still those of SoundCraft: Orion-Studio has no nightly builds.
