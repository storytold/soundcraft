//! The card shown while the plugin scan runs: what it is doing, the plugin it is on and how far it
//! has got. The scan itself runs on a background thread (see `soundcraft_vst3_host::rescan`), so
//! the card does not block the window; it only appears when a scan takes noticeable time.

use crate::theme::Tokens;
use soundcraft_vst3_host::ScanProgress;
use std::time::Duration;

/// A scan that finishes sooner than this (a refresh from the saved list, say) shows no card.
const SHOW_AFTER: Duration = Duration::from_millis(500);
/// How often the card redraws while a scan runs.
const REDRAW: Duration = Duration::from_millis(100);
const CARD_WIDTH: f32 = 340.0;

/// Draws the card for the scan in progress, if there is one and it has run for a while.
pub(crate) fn show(ctx: &egui::Context) {
    let Some(progress) = soundcraft_vst3_host::scan_progress() else { return };
    // The scan changes without any input, so keep drawing until it is over.
    ctx.request_repaint_after(REDRAW);
    if due(&progress) {
        card(ctx, &progress);
    }
}

fn due(progress: &ScanProgress) -> bool {
    progress.elapsed >= SHOW_AFTER
}

/// How much of the scan is done, from 0 to 1 (0 while the number of bundles is not known yet).
fn fraction(progress: &ScanProgress) -> f32 {
    if progress.total == 0 {
        return 0.0;
    }
    (progress.done as f32 / progress.total as f32).clamp(0.0, 1.0)
}

fn card(ctx: &egui::Context, progress: &ScanProgress) {
    let t = Tokens::current();
    egui::Area::new(egui::Id::unique("plugin_scan_card"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(t.panel_bg)
                .stroke(egui::Stroke::new(1.0, t.border_light))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(CARD_WIDTH);
                    ui.label(egui::RichText::new(crate::localization::text("Scanning plug-ins")).strong().size(16.0).color(t.text));
                    ui.add_space(4.0);
                    // The plugin on its own line, so a long name doesn't move the bar; the count
                    // under the bar, on the card's own background where its colour reads, says the
                    // same thing as the bar for anyone who can't see the fill.
                    ui.add(egui::Label::new(egui::RichText::new(&progress.current).color(t.text_dim)).truncate());
                    ui.add_space(8.0);
                    let count = crate::localized_format!("{done} of {total}", done = progress.done, total = progress.total);
                    ui.add(egui::ProgressBar::new(fraction(progress)).desired_width(CARD_WIDTH).fill(t.accent));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(count).color(t.text_dim));
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(done: usize, total: usize, elapsed_ms: u64) -> ScanProgress {
        ScanProgress { done, total, current: "Plugin".into(), elapsed: Duration::from_millis(elapsed_ms) }
    }

    #[test]
    fn the_bar_grows_with_the_scan_and_stays_within_its_range() {
        assert!(fraction(&progress(1, 10, 0)) < fraction(&progress(5, 10, 0)));
        assert!(fraction(&progress(5, 10, 0)) < fraction(&progress(9, 10, 0)));
        assert_eq!(fraction(&progress(0, 0, 0)), 0.0, "no count yet");
        assert!(fraction(&progress(12, 10, 0)) <= 1.0);
    }

    #[test]
    fn only_a_scan_that_takes_a_while_gets_a_card() {
        assert!(!due(&progress(1, 10, 100)));
        assert!(due(&progress(1, 10, 5_000)));
    }

    #[test]
    fn the_card_names_the_plugin_being_loaded() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        // A new area is laid out invisibly on its first frame, and later updates carry only what changed.
        let mut names = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| card(ui.ctx(), &progress(3, 10, 5_000)));
            out.textures_delta.clear();
            for (_, n) in out.platform_output.accesskit_update.into_iter().flat_map(|u| u.nodes) {
                names.extend(n.label().map(str::to_owned));
                names.extend(n.value().map(str::to_owned));
            }
        }
        let named = |name: &str| names.iter().any(|n| n == name);
        assert!(named("Plugin"), "the plugin's name is exposed");
        assert!(named("Scanning plug-ins"), "the heading is exposed");
        assert!(named("3 of 10"), "the count is exposed");
    }
}
