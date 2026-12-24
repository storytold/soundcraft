//! Scroll to Track: finds a track by its name or number and brings it into view.
use super::buttons_enabled;
use crate::theme::{Tokens, regular, rgb};
use egui::{Align2, Rect, Sense, Stroke, pos2, vec2};
use soundcraft_model::{Session, TrackId};

/// The list's tallest height, in points; it scrolls past that.
const LIST_HEIGHT: f32 = 220.0;
const ROW_HEIGHT: f32 = 20.0;

#[derive(Debug, Clone)]
pub struct ScrollToTrack {
    /// Every track when the dialog opened: its number, as Track Number shows it, its name and its colour.
    tracks: Vec<(TrackId, usize, String, [u8; 3])>,
    find: String,
    /// The row that OK goes to; the first one shown when the text leaves it out.
    chosen: Option<TrackId>,
}

impl ScrollToTrack {
    pub(super) fn new(s: &Session) -> Self {
        let tracks = s.tracks.iter().enumerate().map(|(i, t)| (t.id, i + 1, t.name.clone(), t.color)).collect();
        ScrollToTrack { tracks, find: String::new(), chosen: s.edit.selected_tracks.first().copied() }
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
    pub(super) fn show(&mut self, ui: &mut egui::Ui, enter: bool, first_frame: bool) -> Option<TrackId> {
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
        let at = if field.changed() { 0 } else { at.saturating_add_signed(step as isize).min(found.len().saturating_sub(1)) };
        self.chosen = found.get(at).map(|&i| self.tracks[i].0);
        let mut picked = None;
        let t = Tokens::current();
        egui::ScrollArea::vertical().id_salt("scroll_to_track").max_height(LIST_HEIGHT).min_scrolled_height(LIST_HEIGHT).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            for (row, &i) in found.iter().enumerate() {
                // Drawn like the rows of the Tracks list.
                let (id, number, name, color) = &self.tracks[i];
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, row == at, format!("{number} {name}")));
                let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
                if row == at {
                    painter.rect_filled(r, 0.0, t.row_selected);
                }
                let (middle, bar) = (r.center().y, r.min.x + 32.0);
                painter.text(pos2(bar - 8.0, middle), Align2::RIGHT_CENTER, number, regular(12.0), t.text);
                painter.rect_filled(Rect::from_center_size(pos2(bar, middle), vec2(4.0, 12.0)), 0.0, rgb(*color));
                painter.text(pos2(bar + 10.0, middle), Align2::LEFT_CENTER, name, regular(12.0), t.text);
                if resp.has_focus() {
                    painter.rect_stroke(r, 2.0, Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
                }
                if row == at && (first_frame || step != 0 || field.changed()) {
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
        let ok = buttons_enabled(ui, "OK", enter, self.chosen.is_some());
        picked.or(self.chosen.filter(|_| ok))
    }
}
