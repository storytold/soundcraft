//! The card shown while the plugin scan runs: what it is doing and how far it has got. The scan
//! itself runs in helper processes off this thread (`soundcraft_vst3_host::scan_in_background`),
//! so the card never blocks the window; it only appears once a scan takes noticeable time. The
//! plugin menu shows the same progress for anyone who opens it before the scan ends.

use crate::theme::Tokens;
use std::time::{Duration, Instant};

/// When the card's delay started, kept in egui's own store (`Instant` needs a `Default` there).
#[derive(Clone, Copy)]
struct Since(Instant);

impl Default for Since {
    fn default() -> Self {
        Since(Instant::now())
    }
}

/// A scan that finishes sooner than this (one served from the cache, say) shows no card.
const SHOW_AFTER: Duration = Duration::from_millis(500);
/// How often the card redraws while a scan runs.
const REDRAW: Duration = Duration::from_millis(100);
const CARD_WIDTH: f32 = 340.0;

/// Draws the card for the scan in progress, if there is one and it has run for a while.
pub(crate) fn show(ctx: &egui::Context) {
    let started = egui::Id::NULL.with("plugin_scan_started");
    if !running() {
        ctx.data_mut(|d| d.remove_temp::<Since>(started));
        return;
    }
    // The scan moves on without any input of ours, so keep drawing until it is over.
    ctx.request_repaint_after(REDRAW);
    let since = ctx.data_mut(|d| *d.get_temp_mut_or_default::<Since>(started));
    if since.0.elapsed() >= SHOW_AFTER {
        card(ctx, soundcraft_vst3_host::isolated::progress());
    }
}

/// Whether a scan is running now: helper processes are on, they have listed the files to scan, and
/// no list is ready yet.
fn running() -> bool {
    soundcraft_vst3_host::isolated::enabled() && !soundcraft_vst3_host::scan_done() && soundcraft_vst3_host::isolated::progress().1 > 0
}

/// How much of the scan is done, from 0 to 1.
fn fraction((done, total): (usize, usize)) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (done as f32 / total as f32).clamp(0.0, 1.0)
}

fn card(ctx: &egui::Context, progress: (usize, usize)) {
    let t = Tokens::current();
    egui::Area::new(egui::Id::NULL.with("plugin_scan_card"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(t.panel_bg)
                .stroke(egui::Stroke::new(1.0, t.border_light))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.set_width(CARD_WIDTH);
                    ui.label(egui::RichText::new(crate::localization::text("Scanning plugins…")).color(t.text).size(16.0));
                    ui.add_space(10.0);
                    ui.add(egui::ProgressBar::new(fraction(progress)).desired_width(CARD_WIDTH).fill(t.accent));
                    ui.add_space(4.0);
                    // Under the bar, on the card's own background, where its colour reads.
                    ui.label(egui::RichText::new(format!("{} / {}", progress.0, progress.1)).color(t.text_dim));
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_fills_with_the_files_done_and_is_empty_before_any_are_counted() {
        assert_eq!(fraction((0, 0)), 0.0, "nothing counted yet");
        assert_eq!(fraction((5, 10)), 0.5);
        assert_eq!(fraction((10, 10)), 1.0);
        assert_eq!(fraction((12, 10)), 1.0, "never past the end");
    }
}
