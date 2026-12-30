//! The controls a Step Sequencer row has beside its name: how many steps it repeats and how long each one is.
use super::STEP_TICKS;
use crate::SoundApp;
use crate::localization::{error_text, text};
use crate::panels::midi_editor::announce;
use crate::theme::regular;
use egui::{PopupCloseBehavior, Rect, Role, Ui, WidgetInfo};
use serde_json::{Value, json};

const SIZES: [&str; 7] = ["1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32", "1/32T"];

/// How a row runs, as `midi.step_row` takes it.
pub(super) struct Setup {
    pub(super) length: i64,
    pub(super) size: String,
}

/// What a row is set to, in words.
pub(super) fn summary(row: &Setup) -> String {
    crate::localized_format!("{length} × {size}", length = row.length, size = row.size)
}

/// The ticks of one step of `size`.
pub(super) fn step_ticks(size: &str) -> i64 {
    let (size, triplet) = size.strip_suffix('T').map_or((size, false), |s| (s, true));
    let denom = size.strip_prefix("1/").and_then(|d| d.parse::<i64>().ok()).filter(|d| *d > 0).unwrap_or(16);
    (soundcraft_time::TICKS_PER_QUARTER * 4 / denom * if triplet { 2 } else { 3 } / 3).max(1)
}

/// The most steps of `size` in a clip of `steps` sixteenths, a last one that is at least half inside it included. The
/// command has the last word at the clip's end.
fn longest(steps: i64, size: &str) -> i64 {
    let step = step_ticks(size);
    ((steps.saturating_mul(STEP_TICKS) + step / 2) / step).max(1)
}

/// The controls of the row the keyboard cursor is in; `steps` is the clip's length in sixteenths and `set_up` whether
/// the row has a length of its own. Returns what to change it to, and whether one of them just took the focus.
pub(super) fn controls(
    app: &SoundApp,
    ui: &mut Ui,
    rect: Rect,
    (clip, pitch): (u64, u8),
    row: &Setup,
    steps: i64,
    set_up: bool,
) -> (Option<Value>, bool) {
    let mut change = None;
    let scope = ("step_row", app.doc_epoch, clip, pitch);
    let builder = egui::UiBuilder::new().id_salt(scope).max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center));
    let mut ui = ui.new_child(builder);
    ui.spacing_mut().item_spacing.x = 3.0;
    ui.spacing_mut().button_padding.x = 4.0;
    ui.style_mut().override_font_id = Some(regular(11.0));

    // A drag shows its value but sets the row once, when it ends: on the way to 16 a pass through 3 would lose steps.
    let range = 1..=longest(steps, &row.size).max(row.length);
    let (field, length) = super::tools::settled_field(&mut ui, scope, row.length, |field| field.range(range).speed(0.1));
    let field = field.accessible_name(text("Steps in the row")).on_hover_text(text("Steps the row plays before it starts over"));
    if let Some(length) = length {
        change = Some(json!({"length": length}));
    }

    let size = ui.button(&row.size);
    let give_back = !crate::framework::dialog_open(app, ui.ctx());
    crate::widgets::button_menu(&size, give_back, PopupCloseBehavior::CloseOnClick, |ui| {
        for size in SIZES {
            if ui.radio(row.size == size, size).clicked() && row.size != size {
                change = Some(json!({"step_size": size}));
            }
        }
        ui.separator();
        // The same length again: the command fills what a longer clip end has added.
        if ui.add_enabled(set_up, egui::Button::new(text("Repeat to the clip's end"))).clicked() {
            change = Some(json!({"length": row.length}));
        }
        if ui.add_enabled(set_up, egui::Button::new(text("Plain row"))).on_hover_text(text("Stop repeating; the notes stay")).clicked() {
            change = Some(json!({"reset": true}));
        }
    });
    size.widget_info(|| WidgetInfo::labeled(Role::Button, true, crate::localized_format!("{size} step size", size = row.size)));
    super::tools::describe_menu(&size);
    let focused = field.gained_focus() || size.gained_focus();
    (change, focused)
}

pub(super) fn apply(app: &mut SoundApp, clip: u64, pitch: u8, row: &str, mut params: Value) {
    params["clip"] = json!(clip);
    params["pitch"] = json!(pitch);
    match app.run("midi.step_row", params) {
        Ok(r) => {
            let setup = match (r["length"].as_i64(), r["step_size"].as_str()) {
                (Some(length), Some(size)) => summary(&Setup { length, size: size.to_string() }),
                _ => text("Plain row").to_string(),
            };
            announce(app, crate::localized_format!("{row}: {setup}", row = row, setup = setup));
        }
        Err(e) => {
            // Said here, so the status line only shows it.
            app.ui.announcement.clear();
            announce(app, error_text(&e));
        }
    }
}
