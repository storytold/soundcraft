# The Mix window on a second monitor

The bar over the strips has two buttons.

- **Detach** opens the Mix window in a window of its own, and the main window shows Edit. The first time it goes to a monitor the main
  window isn't on, filling it, if there is one. Its title bar drags it anywhere. Where and how large it was left is kept for the next
  time, also after a restart. **Reattach**, in the same place, or closing it, puts it back into the main window.
- **Full screen**, in the corner, fills the monitor the window is on. Attached, it detaches the window first. F11 and a double-click
  on the bar do the same; Escape leaves full screen.

If the monitor it was on is gone, it opens beside the main window. The keyboard shortcuts work in both windows.

Commands: `window.mix_separate` and `window.mix_fullscreen`, `{value?}`. `crates/ui-egui/src/mix_window/place.rs`.

## Faders and knobs

The pictures of the plate, slot, cap and knob are in `assets/console`; `crates/ui-egui/src/console_skin.rs` draws them. The plate and the
slot keep the shape of their ends and stretch between them. Marks, numbers, focus rings and what the controls do are unchanged.
