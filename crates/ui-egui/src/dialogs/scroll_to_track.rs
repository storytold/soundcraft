//! Scroll to Track: finds a track by its name or number and brings it into view.
use super::buttons_enabled;
use crate::theme::{Tokens, regular, rgb};
use egui::{Align2, Rect, Sense, pos2, vec2};
use soundcraft_model::{Session, TrackId};

/// The list's tallest height, in points; it scrolls past that.
const LIST_HEIGHT: f32 = 220.0;
const ROW_HEIGHT: f32 = 20.0;

#[derive(Debug, Clone)]
pub struct ScrollToTrack {
    /// Every track: its number, as Track Number shows it, its name and its colour.
    tracks: Vec<(TrackId, usize, String, [u8; 3])>,
    find: String,
    /// The row that OK goes to; the first one shown when the text leaves it out.
    chosen: Option<TrackId>,
    /// The list position of the chosen row when the last frame ended, to see it move.
    row: Option<usize>,
}

impl ScrollToTrack {
    pub(super) fn new(s: &Session) -> Self {
        ScrollToTrack { tracks: Self::tracks(s), find: String::new(), chosen: s.edit.selected_tracks.first().copied(), row: None }
    }

    fn tracks(s: &Session) -> Vec<(TrackId, usize, String, [u8; 3])> {
        s.tracks.iter().enumerate().map(|(i, t)| (t.id, i + 1, t.name.clone(), t.color)).collect()
    }

    /// The tracks that `find` names: a number finds the track with that number first, then the names that hold the text.
    fn found(&self) -> Vec<usize> {
        let find = self.find.trim().to_lowercase();
        let number = find.parse::<usize>().ok();
        let shown = |&i: &usize| number == Some(self.tracks[i].1) || self.tracks[i].2.to_lowercase().contains(&find);
        let mut rows: Vec<usize> = (0..self.tracks.len()).filter(shown).collect();
        rows.sort_by_key(|&i| number != Some(self.tracks[i].1));
        rows
    }

    /// The form. Returns the track to go to once OK is pressed.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, s: &Session, enter: bool, first_frame: bool) -> Option<TrackId> {
        // A script can add, rename or delete tracks while the dialog is open.
        self.tracks = Self::tracks(s);
        let before = self.chosen;
        ui.set_min_width(300.0);
        // Up and Down move through the list while the text field keeps the focus.
        let pressed = |ui: &mut egui::Ui, key| i32::from(ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)));
        let step = pressed(ui, egui::Key::ArrowDown) - pressed(ui, egui::Key::ArrowUp);
        let label = crate::localization::text("Track name or number");
        ui.label(label);
        let field = crate::widgets::named_text_field(ui.add(egui::TextEdit::singleline(&mut self.find).desired_width(f32::INFINITY)), label);
        if first_frame {
            field.request_focus();
        }
        let found = self.found();
        let at = found.iter().position(|&i| Some(self.tracks[i].0) == self.chosen).unwrap_or(0);
        // New text starts from its best match again.
        let at = if field.changed() { 0 } else { at };
        let at = at.saturating_add_signed(step as isize).min(found.len().saturating_sub(1));
        self.chosen = found.get(at).map(|&i| self.tracks[i].0);
        // Enter ends the typing; with nothing to go to, the text can still be corrected.
        if enter && self.chosen.is_none() {
            field.request_focus();
        }
        // The focus stays in the text, so a screen reader has to be told which track OK goes to.
        if !first_frame && self.chosen != before {
            let row = found.get(at).map(|&i| format!("{} {}", self.tracks[i].1, self.tracks[i].2));
            let said = row.as_deref().unwrap_or(crate::localization::text("No track matches."));
            craft_ui::runtime::access::announce(ui.ctx(), said, craft_ui::runtime::access::Politeness::Polite);
        }
        // Taken before the rows can be clicked: a click chooses a row that is in view already. The choice moved when the
        // refresh chose another track, or the same one sits at another position in the list.
        let moved = self.chosen != before || self.chosen.map(|_| at) != self.row;
        let mut picked = None;
        let t = Tokens::current();
        egui::ScrollArea::vertical().id_salt("scroll_to_track").max_height(LIST_HEIGHT).min_scrolled_height(LIST_HEIGHT).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            for (row, &i) in found.iter().enumerate() {
                // Drawn like the rows of the Tracks list. Not in the Tab order: Up and Down choose, and Tab goes on to OK.
                let (id, number, name, color) = &self.tracks[i];
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::CLICK);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, row == at, format!("{number} {name}")));
                let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
                if row == at {
                    painter.rect_filled(r, 0.0, t.row_selected);
                }
                let ink = if row == at { t.on_row(t.text, 4.5) } else { t.text };
                let (middle, bar) = (r.center().y, r.min.x + 32.0);
                painter.text(pos2(bar - 8.0, middle), Align2::RIGHT_CENTER, number, regular(12.0), ink);
                painter.rect_filled(Rect::from_center_size(pos2(bar, middle), vec2(4.0, 12.0)), 0.0, rgb(*color));
                painter.text(pos2(bar + 10.0, middle), Align2::LEFT_CENTER, name, regular(12.0), ink);
                // Also when the live refresh moved the choice: another track is chosen (the chosen one was deleted or renamed away), or
                // the chosen one sits at another row (a track was added, moved, deleted or renamed above it).
                if row == at && (first_frame || step != 0 || field.changed() || moved) {
                    resp.scroll_to_me(None);
                }
                if resp.clicked() {
                    self.chosen = Some(*id);
                }
                if resp.double_clicked() {
                    picked = Some(*id);
                }
            }
            if found.is_empty() {
                ui.label(egui::RichText::new(crate::localization::text("No track matches.")).color(t.text_dim));
            }
        });
        self.row = found.iter().position(|&i| Some(self.tracks[i].0) == self.chosen);
        let ok = buttons_enabled(ui, "OK", enter, self.chosen.is_some());
        picked.or(self.chosen.filter(|_| ok))
    }
}
