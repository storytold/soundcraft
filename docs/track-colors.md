# Track colors

A click on a track's color opens a wheel beside it: on the strip at the end of its header in the Edit window, on the band at the
top or the foot of its strip in the Mix window, or with *Track Color…* in the track's menu and the Track menu.

- **Wheel**: hue around, stronger colors towards the rim. The track is colored while the pointer moves; a gesture is one undo step.
  With the focus on it, the arrow keys turn it.
- **Brightness** and the color's **code** (`#RRGGBB`) are beside it, with the color from before.
- **Swatches**: those of the Color Palette, and under them *My Colors*: + keeps the color shown, a right-click removes one. They
  are kept with the preferences, for every session.

When the track is one of several selected, all of them are colored. The window is dragged by its title and stays
open while you work: a click on another track's color takes that track. The cross in its corner, or Escape, closes it. A
double-click on the strip in the Edit window opens the Color Palette, which also colors clips, groups and markers.

`crates/ui-egui/src/track_color.rs`; the command is `track.color`.
