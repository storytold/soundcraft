use super::{Align2, SoundApp, Tokens, Ui, json, mono, pos2, vec2};
use crate::controls::EditorUi as _;
use crate::keymap::tip;
use egui::{Rect, Sense};
use soundcraft_model::Session;
use soundcraft_time::{Samples, TimeFormat, format_length};

pub(super) fn transport_window(app: &mut SoundApp, ctx: &egui::Context) {
    // craft-ui's tool bar holds each row of buttons: the toolbar role and a name for assistive technology. It lies flat
    // on the window, and wraps so that a longer language hides no button.
    use craft_ui::bars::{Bar, BarKind};
    use craft_ui::contract::{PadEdges, ShowContainer as _};
    use craft_ui::style::SurfaceKind;
    let bar =
        |name: &'static str| Bar::new(crate::localization::text(name), BarKind::Tool).surface(SurfaceKind::Panel).pad_edges(PadEdges::Block).wrap();
    let mut open = app.ui.show_transport;
    if !open {
        return;
    }
    let t = Tokens::current();
    let palette = app.toolbar_display_palette();
    let theme = if crate::look::chosen(app) == craft_theme::Mode::Light { egui::Theme::Light } else { egui::Theme::Dark };
    let style = ctx.style_of(theme);
    let window = egui::Window::new(crate::localization::text("Transport"))
        .id(egui::Id::unique("Transport"))
        .open(&mut open)
        .resizable(false)
        .default_pos(pos2(400.0, 500.0))
        // The bars fill the window's width: room for the options on one line in English.
        .default_width(364.0);
    let shown = window.show(ctx, |ui| {
        let display_fill = palette.color(style.visuals.window_fill());
        let display_ink = palette.ink_on(t.counter_text, display_fill);
        let display = egui::Frame::new().fill(display_fill);
        let flags = &app.engine.session().edit.flags;
        let flags: std::collections::BTreeSet<String> = flags.iter().filter(|f| !f.starts_with(soundcraft_mix::SETTLED_FLAG)).cloned().collect();
        let expanded = flags.contains("view.transport.expanded");
        bar("Transport controls").show(ui, |ui, _| {
            let mac = ui.ctx().os().is_mac();
            // The names are the Edit toolbar's tooltips, so both transports read the same.
            for (icon, cmd, name) in [
                ("rtz", "transport.rtz", "Return to Zero (Home)"),
                ("rewind", "transport.rewind", "Rewind"),
                ("stop", "transport.stop", "Stop (Space)"),
                ("play", "transport.play", "Play (Space)"),
                ("pause", "transport.pause", "Pause"),
                ("ffwd", "transport.fast_forward", "Fast Forward"),
                ("end", "transport.go_to_end", "Go to End (End)"),
                // Named by `record_tip`, as the Edit toolbar's Record key.
                ("record", "transport.record_ready", ""),
            ] {
                let size = vec2(34.0, 26.0);
                if cmd == "transport.play" {
                    let face = crate::toolbar::KeyFace { paint: crate::widgets::key_unfocused, off: crate::widgets::key_fill };
                    crate::toolbar::play_button(app, ui, size, face);
                    continue;
                }
                let record = cmd == "transport.record_ready";
                let resp = if record {
                    let name = crate::toolbar::record_tip(mac, app.pass_waits_for_note());
                    let resp = crate::widgets::icon_button(ui, size, icon, crate::toolbar::record_lit(app, ui.ctx()), &name);
                    // Its state for assistive technology holds while the button flashes.
                    let on = app.engine.transport.recording || app.record_ready();
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &*name));
                    resp
                } else if cmd == "transport.pause" {
                    crate::widgets::icon_button(ui, size, icon, app.engine.is_paused(), &tip(name, cmd, mac))
                } else {
                    crate::widgets::icon_action(ui, size, icon, &tip(name, cmd, mac))
                };
                if record && let Some(why) = app.record_hint() {
                    egui::Tooltip::for_widget(&resp).show(|ui| ui.caption(why));
                }
                // Rewind and Fast Forward act once when let go, even after a long hold.
                let acts = if matches!(cmd, "transport.rewind" | "transport.fast_forward") {
                    crate::widgets::acts_on_release(&resp)
                } else {
                    resp.clicked()
                };
                if acts {
                    let _ = if cmd == "transport.record_ready" { app.record_ready_from_window() } else { app.run(cmd, json!({})) };
                }
            }
            if flags.contains("view.transport.output_meters") {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 26.0), Sense::hover());
                let m = app.main_meter;
                crate::widgets::meter(ui, Rect::from_min_size(r.min, vec2(10.0, 26.0)), m.level[0], m.hold[0], m.clip);
                crate::widgets::meter(ui, Rect::from_min_size(pos2(r.min.x + 12.0, r.min.y), vec2(10.0, 26.0)), m.level[1], m.hold[1], m.clip);
                let name = crate::localization::text("Main output");
                if crate::widgets::clip_light(ui, r, ui.scope_id().with("transport_clip_light"), m.clip, name) {
                    let _ = app.run("track.clear_clip_indicators", json!({}));
                }
            }
        });
        let s = app.engine.session_arc();
        let fmt = |x: i64| s.format_position(x, s.edit.main_counter);
        if flags.contains("view.transport.counters") || expanded || flags.is_empty() {
            display.show(ui, |ui| {
                ui.add(crate::controls::report_text(egui::RichText::new(fmt(app.engine.counter_position())).font(mono(20.0)).color(display_ink)));
            });
        }
        if expanded {
            let e = &s.edit;
            let range = soundcraft_engine::playback_range(&s);
            display.show(ui, |ui| {
                if palette != crate::look::DisplayPalette::default() {
                    ui.visuals_mut().override_text_color = Some(display_ink);
                    ui.visuals_mut().text_edit_bg_color = Some(palette.color(style.visuals.text_edit_bg_color()));
                }
                egui::Grid::new("tx_exp").num_columns(4).show(ui, |ui| {
                    ui.caption(crate::localization::text("Start"));
                    ui.add(crate::controls::report_text(egui::RichText::new(fmt(range.start)).font(mono(11.0))));
                    ui.caption(crate::localization::text("Pre-roll"));
                    roll_field(app, ui, Roll::Pre);
                    ui.end_row();
                    ui.caption(crate::localization::text("End"));
                    ui.add(crate::controls::report_text(egui::RichText::new(fmt(range.end)).font(mono(11.0))));
                    ui.caption(crate::localization::text("Post-roll"));
                    roll_field(app, ui, Roll::Post);
                    ui.end_row();
                    ui.caption(crate::localization::text("Length"));
                    let length = soundcraft_time::format_length(range.start, range.len(), e.main_counter, s.sample_rate, &s.tempo, s.frame_rate);
                    ui.add(crate::controls::report_text(egui::RichText::new(length).font(mono(11.0))));
                    ui.end_row();
                });
            });
        }
        if flags.contains("view.transport.midi_controls") || expanded {
            let (click, countoff, merge, loop_rec, prepost) = {
                let e = &app.engine.session().edit;
                (e.click, e.countoff, e.midi_merge, e.loop_record, e.pre_post_roll)
            };
            // Wait for Note: lit while on, flashing while the transport waits for a MIDI event.
            let wait_for_note = app.wait_for_note();
            let wait_lit = crate::toolbar::note_wait_lit(app, ui.ctx()).unwrap_or(wait_for_note);
            bar("Transport options").show(ui, |ui, _| {
                let resp = ui.selectable_label(wait_lit, crate::localization::text("Wait for Note"));
                // Its state for assistive technology holds while it flashes.
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, wait_for_note, crate::localization::text("Wait for Note")));
                if resp.on_hover_text(crate::toolbar::wait_for_note_tip()).clicked() {
                    let _ = app.run("options.wait_for_note", json!({}));
                }
                for (label, on, cmd) in [
                    ("Click", click, "options.click"),
                    ("Count Off", countoff, "options.countoff"),
                    ("MIDI Merge", merge, "options.midi_merge"),
                    ("Loop Rec", loop_rec, "options.loop_record"),
                    ("Pre/Post", prepost, "options.pre_post_roll"),
                ] {
                    if ui.choice(on, crate::localization::text(label)).clicked() {
                        let _ = app.run(cmd, json!({}));
                    }
                }
            });
            let tick = app.engine.session().tempo.samples_to_ticks(app.position(), app.engine.session().sample_rate);
            let bpm = app.engine.session().tempo.tempo_at_tick(tick);
            let m = app.engine.session().tempo.meter_at_tick(tick);
            display.show(ui, |ui| {
                ui.add(crate::controls::report_text(
                    egui::RichText::new(crate::localized_format!("♩ = {bpm:.2}   {n}/{d}", bpm = bpm, n = m.numerator, d = m.denominator))
                        .font(mono(12.0))
                        .color(display_ink),
                ));
            });
        }
    });
    super::escape::window(ctx, &shown, &mut open);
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
/// the selection Length (two beats of pre-roll read as beats in Bars|Beats). A pre-roll
/// reaching back past zero is measured from zero, as `typed_length` reads it.
fn roll_text(s: &Session, roll: Roll) -> String {
    let (len, anchor) = roll.length_and_anchor(s);
    let start = if roll == Roll::Pre { anchor.saturating_sub(len).max(0) } else { anchor };
    format_length(start, len, s.edit.main_counter, s.sample_rate, &s.tempo, s.frame_rate)
}

/// The Transport window's Pre-roll or Post-roll field. Clicking it selects the whole value; the
/// typed length is entered with Enter or by leaving the field, and `/` enters the pre-roll and moves
/// on to the post-roll; `/` with nothing typed keeps the value and only moves on. Escape puts the old value back. Text that is no length in the main counter format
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
    let mut field = egui::TextEdit::singleline(&mut text).id(id).font(mono(11.0)).desired_width(96.0);
    let palette = app.toolbar_display_palette();
    if palette != crate::look::DisplayPalette::default() {
        let fill = ui.visuals().text_edit_bg_color();
        let ink = palette.ink_on(Tokens::current().counter_text, fill);
        field = field.text_color(crate::waveform_appearance::ensure_contrast(ink, fill));
    }
    let mut out = field.show(ui);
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
        // `/` with nothing typed only moves on, as it moves between the counter fields.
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
    let shown = egui::Window::new(crate::localization::text("Big Counter"))
        .id(egui::Id::unique("Big Counter"))
        .open(&mut open)
        .default_size(vec2(520.0, 110.0))
        .show(ctx, |ui| {
            let s = app.engine.session();
            let txt = s.format_position(app.engine.counter_position(), s.edit.main_counter);
            let r = ui.available_rect_before_wrap();
            let t = Tokens::current();
            let (ink, fill) = app.toolbar_display_palette().pair(t.counter_text, t.big_counter_bg);
            ui.painter().rect_filled(r, 4.0, fill);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, txt, mono((r.height() * 0.6).clamp(20.0, 120.0)), ink);
        });
    super::escape::window(ctx, &shown, &mut open);
    app.ui.show_big_counter = open;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use egui::accesskit::{Role, Toggled};
    use egui::os::OperatingSystem;
    use egui::{Event, Modifiers, PointerButton};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use soundcraft_engine::TransportRequest;
    use soundcraft_model::Session;
    use soundcraft_time::{Range, SampleRate, TICKS_PER_QUARTER, TimeFormat};

    // Draw the real controls without draining their requests into an audio device.
    fn play_controls(floating: bool) -> Harness<'static, SoundApp> {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.show_transport = floating;
        app.engine.session_mut().edit.loop_playback = false;
        let mut h = Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, false);
            })
            .with_size(vec2(1800.0, 800.0))
            .build_ui_state(
                move |ui, app: &mut SoundApp| {
                    if floating {
                        transport_window(app, ui.ctx());
                    } else {
                        crate::toolbar::show(app, ui);
                    }
                },
                app,
            );
        h.run_steps(3);
        h
    }

    fn play_click(h: &mut Harness<'_, SoundApp>, button: PointerButton, modifiers: Modifiers) {
        let label = if h.state().engine.session().edit.loop_playback { "Play (Loop Playback)" } else { "Play" };
        let pos = h.get_by_role_and_label(Role::Button, label).rect().center();
        h.event(Event::PointerMoved(pos));
        h.step();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button, pressed, modifiers });
            h.step();
        }
        h.run_steps(2);
    }

    #[test]
    fn play_clicks_choose_one_mode_without_restarting_a_live_pass() {
        for floating in [false, true] {
            let mut h = play_controls(floating);
            h.ctx.set_os(OperatingSystem::Mac);
            for (button, looped) in [(PointerButton::Primary, true), (PointerButton::Secondary, false)] {
                play_click(&mut h, button, Modifiers::CTRL);
                assert_eq!(h.state().engine.session().edit.loop_playback, looped);
                assert!(h.state().engine.transport_requests.is_empty());
                assert!(h.query_by_label("Half-Speed Playback").is_none());
            }
            play_click(&mut h, PointerButton::Primary, Modifiers::SHIFT);
            assert_eq!(h.state().engine.transport_requests, [TransportRequest::HalfSpeed]);
            h.state_mut().engine.transport_requests.clear();
            h.state_mut().engine.transport.playing = true;
            play_click(&mut h, PointerButton::Primary, Modifiers::SHIFT);
            play_click(&mut h, PointerButton::Secondary, Modifiers::CTRL);
            assert!(!h.state().engine.session().edit.loop_playback);
            assert!(h.state().engine.transport_requests.is_empty());
            h.state_mut().engine.transport.playing = false;
            h.state_mut().engine.transport.recording = true;
            play_click(&mut h, PointerButton::Primary, Modifiers::SHIFT);
            play_click(&mut h, PointerButton::Primary, Modifiers::CTRL);
            assert!(!h.state().engine.session().edit.loop_playback);
            assert!(h.state().engine.transport_requests.is_empty());
            h.state_mut().engine.transport.recording = false;
            h.ctx.set_os(OperatingSystem::Windows);
            for mods in [Modifiers::NONE, Modifiers { ctrl: true, command: true, ..Modifiers::NONE }] {
                play_click(&mut h, PointerButton::Primary, mods);
                assert_eq!(h.state().engine.transport_requests, [TransportRequest::Play]);
                assert!(!h.state().engine.session().edit.loop_playback);
                h.state_mut().engine.transport_requests.clear();
            }
        }
    }

    #[test]
    fn play_menu_shows_loop_state_and_starts_half_speed_only_when_chosen() {
        for floating in [false, true] {
            let mut h = play_controls(floating);
            play_click(&mut h, PointerButton::Secondary, Modifiers::NONE);
            let item = h.get_by_role_and_label(Role::CheckBox, "Loop Playback");
            assert_eq!(item.accesskit_node().toggled(), Some(Toggled::False));
            item.click();
            h.run_steps(3);
            assert!(h.state().engine.session().edit.loop_playback);
            play_click(&mut h, PointerButton::Secondary, Modifiers::NONE);
            assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Loop Playback").accesskit_node().toggled(), Some(Toggled::True));
            assert!(h.state().engine.transport_requests.is_empty());
            h.get_by_label("Half-Speed Playback").click();
            h.run_steps(3);
            assert_eq!(h.state().engine.transport_requests, [TransportRequest::HalfSpeed]);
            h.state_mut().engine.transport_requests.clear();
            h.state_mut().engine.transport.recording = true;
            play_click(&mut h, PointerButton::Secondary, Modifiers::NONE);
            assert!(h.get_by_label("Half-Speed Playback").accesskit_node().is_disabled());
            assert!(h.get_by_role_and_label(Role::CheckBox, "Loop Playback").accesskit_node().is_disabled());
        }
    }

    #[test]
    fn a_new_sessions_transport_window_has_the_counter_until_it_is_turned_off() {
        let mut h = play_controls(true);
        let counter = |h: &Harness<'_, SoundApp>| {
            let (app, s) = (h.state(), h.state().engine.session());
            h.query_by_label(&s.format_position(app.engine.counter_position(), s.edit.main_counter)).is_some()
        };
        assert!(counter(&h));
        h.state_mut().run("view.transport_counters", json!({})).unwrap();
        h.run_steps(2);
        assert!(!counter(&h));
    }

    fn assert_readout(h: &Harness<'_, SoundApp>, name: &str, value: &str) {
        let label = h.get_by_label(name).rect();
        assert!(
            h.query_all_by_label(value).any(|node| {
                let value = node.rect();
                value.min.x >= label.max.x && (value.center().y - label.center().y).abs() < 4.0
            }),
            "{name} should be followed by {value}"
        );
    }

    /// The roll fields are text fields that show the length in the main counter format.
    fn roll_field_text(h: &Harness<'_, SoundApp>, name: &str) -> String {
        h.get_by_role_and_label(Role::TextInput, name).value().unwrap_or_default()
    }

    #[test]
    fn expanded_transport_shows_the_range_that_is_played_and_preserves_rolls() {
        let mut session = Session::new("Transport readouts", SampleRate::HZ_48000);
        session.tempo.set_tempo(0, 120.0).unwrap();
        session.tempo.set_tempo(4 * TICKS_PER_QUARTER, 60.0).unwrap();
        let played = Range::new(72_000, 192_000); // One beat at 120 BPM, then two at 60 BPM.
        session.edit.selection = Range::new(30_000, 240_000);
        session.edit.timeline_selection = played;
        session.edit.link_timeline_edit = false;
        session.edit.main_counter = TimeFormat::Samples;
        session.edit.pre_roll = 24_000;
        session.edit.post_roll = 72_000;
        session.edit.pre_post_roll = false;
        session.edit.flags.insert("view.transport.expanded".into());

        let mut app = SoundApp::new(soundcraft_engine::Engine::new(session), None, Services::default());
        app.ui.show_transport = true;
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1200.0, 850.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);

        // Two one-second steps from where Play starts stay inside the Timeline range. Only the counter moves.
        for _ in 0..2 {
            h.state_mut().run("transport.fast_forward", json!({})).unwrap();
        }
        h.run_steps(3);
        assert!(h.query_by_label("168000").is_some());
        assert_eq!(h.state().position(), 72_000);
        assert_readout(&h, "Start", "72000");
        assert_readout(&h, "End", "192000");
        assert_readout(&h, "Length", "120000");
        assert_eq!(roll_field_text(&h, "Pre-roll"), "24000");
        assert_eq!(roll_field_text(&h, "Post-roll"), "72000");
        h.get_by_label("Pre/Post").click();
        h.run_steps(3);
        assert!(h.state().engine.session().edit.pre_post_roll);

        h.state_mut().engine.session_mut().edit.timeline_selection = Range::point(played.start);
        h.run_steps(3);
        assert_readout(&h, "Length", "0");

        let edit = &mut h.state_mut().engine.session_mut().edit;
        edit.timeline_selection = played;
        edit.main_counter = TimeFormat::BarsBeats;
        h.run_steps(3);
        assert_readout(&h, "Length", "0| 3| 000");
        assert_eq!(roll_field_text(&h, "Pre-roll"), "0| 1| 000");
        assert_eq!(roll_field_text(&h, "Post-roll"), "0| 1| 480");

        h.state_mut().run("view.transport_expanded", json!({})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("Length").is_none());
        assert!(h.query_by_label("0| 3| 000").is_none());
    }

    /// Each row of the window is craft-ui's tool bar with its own name, and its buttons keep their role, name, state
    /// and keyboard: Enter on a focused option runs its command, as a click does.
    #[test]
    fn transport_rows_are_named_toolbars_whose_buttons_work_from_the_keyboard() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.show_transport = true;
        app.engine.session_mut().edit.flags.insert("view.transport.expanded".into());
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1200.0, 850.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let controls = h.get_by_role_and_label(Role::Toolbar, "Transport controls");
        // Record names the record-now keys of the system it runs on (this harness: not macOS).
        for name in ["Return to Zero (Home)", "Stop (Space)", "Record Ready (record at once: F12 or Ctrl+Space)"] {
            let name = crate::localization::text(name);
            assert!(controls.query_by_role_and_label(Role::Button, name).is_some(), "{name} is a button of the bar");
        }
        // Record is named as the toolbar's Record button: it arms the transport (Record Ready).
        assert!(controls.query_by_label_contains("Record Ready").is_some(), "Record is a button of the bar");
        // The last option is inside its bar, not cut off at the window's edge.
        let options = h.get_by_role_and_label(Role::Toolbar, "Transport options");
        assert!(options.rect().contains_rect(options.get_by_label("Pre/Post").rect()), "Pre/Post is cut off");
        let click_on = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.click;
        let toggled = |h: &Harness<'_, SoundApp>| {
            h.get_by_role_and_label(Role::Toolbar, "Transport options").get_by_label("Click").accesskit_node().toggled() == Some(Toggled::True)
        };
        let before = click_on(&h);
        assert_eq!(toggled(&h), before);
        h.get_by_role_and_label(Role::Toolbar, "Transport options").get_by_label("Click").focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(click_on(&h), !before, "Enter on the focused option runs it");
        assert_eq!(toggled(&h), !before, "its state follows");
    }
}
