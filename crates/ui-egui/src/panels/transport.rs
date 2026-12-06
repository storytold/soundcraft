use super::{Align2, Rect, Sense, SoundApp, Tokens, Ui, json, mono, pos2, vec2};
use soundcraft_model::Session;
use soundcraft_time::{Samples, TimeFormat, format_length};

pub(super) fn transport_window(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_transport;
    if !open {
        return;
    }
    let t = Tokens::current();
    egui::Window::new(crate::localization::text("Transport"))
        .id(egui::Id::unique("Transport"))
        .open(&mut open)
        .resizable(false)
        .default_pos(pos2(400.0, 500.0))
        .show(ctx, |ui| {
            let flags = app.engine.session().edit.flags.clone();
            let expanded = flags.contains("view.transport.expanded");
            ui.horizontal(|ui| {
                for (icon, cmd) in [
                    ("rtz", "transport.rtz"),
                    ("rewind", "transport.rewind"),
                    ("stop", "transport.stop"),
                    ("play", "transport.play"),
                    ("ffwd", "transport.fast_forward"),
                    ("end", "transport.go_to_end"),
                    ("record", "transport.record"),
                ] {
                    let resp = crate::widgets::icon_button(
                        ui,
                        vec2(34.0, 26.0),
                        icon,
                        (cmd == "transport.play" && app.is_playing()) || (cmd == "transport.record" && app.engine.transport.recording),
                        cmd,
                    );
                    if cmd == "transport.record"
                        && let Some(why) = app.record_hint()
                    {
                        egui::Tooltip::for_widget(&resp).show(|ui| ui.label(why));
                    }
                    if resp.clicked() {
                        let _ = app.run(cmd, json!({}));
                    }
                }
                if flags.contains("view.transport.output_meters") {
                    let (r, _) = ui.allocate_exact_size(vec2(22.0, 26.0), Sense::hover());
                    let m = app.main_meter;
                    crate::widgets::meter(ui, Rect::from_min_size(r.min, vec2(10.0, 26.0)), m.level[0], m.hold[0], m.clip);
                    crate::widgets::meter(ui, Rect::from_min_size(pos2(r.min.x + 12.0, r.min.y), vec2(10.0, 26.0)), m.level[1], m.hold[1], m.clip);
                }
            });
            let s = app.engine.session_arc();
            let fmt = |x: i64| s.format_position(x, s.edit.main_counter);
            if flags.contains("view.transport.counters") || expanded || flags.is_empty() {
                ui.label(egui::RichText::new(fmt(app.position())).font(mono(20.0)).color(t.counter_text));
            }
            if expanded {
                let e = &s.edit;
                egui::Grid::new("tx_exp").num_columns(4).show(ui, |ui| {
                    ui.label(crate::localization::text("Start"));
                    ui.label(egui::RichText::new(fmt(e.selection.start)).font(mono(11.0)));
                    ui.label(crate::localization::text("Pre-roll"));
                    roll_field(app, ui, Roll::Pre);
                    ui.end_row();
                    ui.label(crate::localization::text("End"));
                    ui.label(egui::RichText::new(fmt(e.selection.end)).font(mono(11.0)));
                    ui.label(crate::localization::text("Post-roll"));
                    roll_field(app, ui, Roll::Post);
                    ui.end_row();
                });
            }
            if flags.contains("view.transport.midi_controls") || expanded {
                let (click, countoff, merge, loop_rec, prepost) = {
                    let e = &app.engine.session().edit;
                    (e.click, e.countoff, e.midi_merge, e.loop_record, e.pre_post_roll)
                };
                ui.horizontal(|ui| {
                    for (label, on, cmd) in [
                        ("Click", click, "options.click"),
                        ("Count Off", countoff, "options.countoff"),
                        ("MIDI Merge", merge, "options.midi_merge"),
                        ("Loop Rec", loop_rec, "options.loop_record"),
                        ("Pre/Post", prepost, "options.pre_post_roll"),
                    ] {
                        if ui.selectable_label(on, crate::localization::text(label)).clicked() {
                            let _ = app.run(cmd, json!({}));
                        }
                    }
                });
                let tick = app.engine.session().tempo.samples_to_ticks(app.position(), app.engine.session().sample_rate);
                let bpm = app.engine.session().tempo.tempo_at_tick(tick);
                let m = app.engine.session().tempo.meter_at_tick(tick);
                ui.label(
                    egui::RichText::new(crate::localized_format!("♩ = {bpm:.2}   {n}/{d}", bpm = bpm, n = m.numerator, d = m.denominator))
                        .font(mono(12.0))
                        .color(t.counter_text),
                );
            }
        });
    app.ui.show_transport = open;
}

/// Which length a Transport roll field sets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Roll {
    Pre,
    Post,
}

impl Roll {
    fn label(self) -> &'static str {
        match self {
            Roll::Pre => "Pre-roll",
            Roll::Post => "Post-roll",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Roll::Pre => "options.pre_roll",
            Roll::Post => "options.post_roll",
        }
    }

    fn field_id(self) -> egui::Id {
        egui::Id::unique(("transport_roll_field", self.label()))
    }

    /// The length, and where it is measured from: back from the selection start for pre-roll,
    /// forward from the selection end for post-roll.
    fn length_and_anchor(self, s: &Session) -> (Samples, Samples) {
        match self {
            Roll::Pre => (s.edit.pre_roll, s.edit.selection.start),
            Roll::Post => (s.edit.post_roll, s.edit.selection.end),
        }
    }
}

/// A roll length as the Transport window shows it: a duration in the main counter format, like
/// the selection Length (Pro Tools shows "Pre-roll enabled for 2 beats" in Bars|Beats). A pre-roll
/// reaching back past zero is measured from zero, as `typed_length` reads it.
fn roll_text(s: &Session, roll: Roll) -> String {
    let (len, anchor) = roll.length_and_anchor(s);
    let start = if roll == Roll::Pre { anchor.saturating_sub(len).max(0) } else { anchor };
    format_length(start, len, s.edit.main_counter, s.sample_rate, &s.tempo, s.frame_rate)
}

/// The Transport window's Pre-roll or Post-roll field. Clicking it selects the whole value; the
/// typed length is entered with Enter or by leaving the field, and `/` enters the pre-roll and moves
/// on to the post-roll (Pro Tools Reference Guide, "Setting Pre- and Post-Roll in the Transport
/// Window"); `/` with nothing typed keeps the value and only moves on. Escape puts the old value back. Text that is no length in the main counter format
/// changes nothing and says so in the status line. Typed text is read in the format the field
/// showed when the entry began, even if the main counter changes before it is entered, and text
/// left as it was then enters nothing.
fn roll_field(app: &mut SoundApp, ui: &mut Ui, roll: Roll) {
    let shown = roll_text(app.engine.session(), roll);
    let id = roll.field_id();
    let draft = id.with("draft");
    // `/` in the pre-roll moves on to the post-roll from the next pass, so the typing that the
    // pre-roll field took in this pass (the `/` itself) does not reach the post-roll field too.
    let handoff = Roll::Post.field_id().with("from_pre_roll");
    let pass = ui.ctx().cumulative_pass_nr();
    if roll == Roll::Post && ui.ctx().memory(|m| m.data.get_temp::<u64>(handoff)).is_some_and(|set_in| set_in < pass) {
        ui.ctx().memory_mut(|m| m.data.remove::<u64>(handoff));
        ui.memory_mut(|m| m.request_focus(id));
    }
    let format = app.engine.session().edit.main_counter;
    let entry: RollDraft = ui.ctx().memory(|m| m.data.get_temp(draft)).unwrap_or_else(|| RollDraft { text: shown.clone(), format, shown });
    let mut text = entry.text.clone();
    let mut out = egui::TextEdit::singleline(&mut text).id(id).font(mono(11.0)).desired_width(96.0).show(ui);
    let resp = crate::widgets::named_text_field(out.response.response.clone(), crate::localization::text(roll.label()));
    if resp.gained_focus() {
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), id);
    }
    let slash = text.contains('/');
    text.retain(|c| c != '/');
    let escaped = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if slash || (resp.lost_focus() && !escaped) {
        ui.ctx().memory_mut(|m| m.data.remove::<RollDraft>(draft));
        // `/` with nothing typed only moves on, as it moves between counter fields in Pro Tools.
        let nothing_typed = slash && text.trim().is_empty();
        if text.trim() != entry.shown && !nothing_typed {
            enter_roll(app, roll, &text, entry.format);
        }
        if slash {
            resp.surrender_focus();
            if roll == Roll::Pre {
                ui.ctx().memory_mut(|m| m.data.insert_temp(handoff, pass));
            }
        }
    } else if ui.memory(|m| m.has_focus(id)) {
        // Memory's focus, not `resp.has_focus()`, which is also false while the OS window is
        // in the background: switching apps mid-entry keeps the typed text.
        ui.ctx().memory_mut(|m| m.data.insert_temp(draft, RollDraft { text, ..entry }));
    } else {
        ui.ctx().memory_mut(|m| m.data.remove::<RollDraft>(draft));
    }
}

/// A roll field's entry in progress: the text so far, and the main counter format and value the
/// field showed when the entry began.
#[derive(Clone)]
struct RollDraft {
    text: String,
    format: TimeFormat,
    shown: String,
}

/// Sets `roll` to the length typed as `text` in `format`.
fn enter_roll(app: &mut SoundApp, roll: Roll, text: &str, format: TimeFormat) {
    let length = {
        let s = app.engine.session();
        let (_, anchor) = roll.length_and_anchor(s);
        crate::dialogs::typed_length(s, text.trim(), format, anchor, roll == Roll::Pre)
    };
    match length {
        Some(length) => {
            let _ = app.run(roll.command(), json!({"length": length}));
        }
        None => {
            app.ui.status = crate::localized_format!(
                "“{text}” is not a length in {format}",
                text = text.trim(),
                format = crate::localization::text(format.label())
            );
        }
    }
}

pub(super) fn big_counter(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_big_counter;
    if !open {
        return;
    }
    egui::Window::new(crate::localization::text("Big Counter"))
        .id(egui::Id::unique("Big Counter"))
        .open(&mut open)
        .default_size(vec2(520.0, 110.0))
        .show(ctx, |ui| {
            let s = app.engine.session();
            let txt = s.format_position(app.position(), s.edit.main_counter);
            let r = ui.available_rect_before_wrap();
            let t = Tokens::current();
            ui.painter().rect_filled(r, 4.0, t.big_counter_bg);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, txt, mono((r.height() * 0.6).clamp(20.0, 120.0)), t.counter_text);
        });
    app.ui.show_big_counter = open;
}
