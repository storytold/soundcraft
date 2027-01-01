use egui::{Color32, Event, FullOutput, Rect, Shape, pos2, vec2};
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, theme::ThemeMode};

/// The theme is one for the whole process, and the tests of this file run at the same time.
static PALETTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug)]
struct Slot {
    rect: Rect,
    /// The face behind the label's centre line.
    fill: Color32,
    /// The face's top and bottom colours.
    faces: [Color32; 2],
    text: Color32,
    border: Color32,
}

// Read the face and foreground emitted by the real Mix drawing path, rather than
// testing a palette token that a custom-painted control might never use.
fn slot(output: &FullOutput, label: &str) -> Slot {
    let text = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.job.text == label => Some(text),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing painted label {label}"));
    let center = text.visual_bounding_rect().center();
    // A used slot is a raised key: a rim, then a face shaded from top to bottom.
    let face = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) if mesh.calc_bounds().contains(center) => Some(mesh),
            _ => None,
        })
        .min_by(|a, b| a.calc_bounds().area().total_cmp(&b.calc_bounds().area()))
        .unwrap_or_else(|| panic!("missing painted slot for {label}"));
    let opaque = || face.vertices.iter().filter(|v| v.color.a() == 255);
    let top = opaque().min_by(|a, b| a.pos.y.total_cmp(&b.pos.y)).unwrap_or_else(|| panic!("{label}: face has no opaque vertices"));
    let bottom = opaque().max_by(|a, b| a.pos.y.total_cmp(&b.pos.y)).unwrap_or(top);
    let k = ((center.y - top.pos.y) / (bottom.pos.y - top.pos.y).max(1.0)).clamp(0.0, 1.0);
    let rim = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.rect.height() <= 17.0 && rect.rect.contains(center) => Some(rect),
            _ => None,
        })
        .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
        .unwrap_or_else(|| panic!("missing painted rim for {label}"));
    let foreground = text.override_text_color.unwrap_or(text.galley.job.sections[0].format.color);
    assert_eq!(text.opacity_factor, 1.0);
    assert_eq!(foreground.a(), 255);
    Slot { rect: rim.rect, fill: top.color.lerp_to_gamma(bottom.color, k), faces: [top.color, bottom.color], text: foreground, border: rim.fill }
}

/// Face colours as painted: the anti-aliased edge sits half a pixel inside the gradient's ends.
fn near(a: [Color32; 2], b: [Color32; 2]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_array().iter().zip(y.to_array()).all(|(p, q)| p.abs_diff(q) <= 2))
}

fn contrast(a: Color32, b: Color32) -> f64 {
    let luminance = |color: Color32| {
        let linear = |channel: u8| {
            let s = f64::from(channel) / 255.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// A click on the used instrument slot at `at` shows its plugin window, and a second click closes it.
fn click_opens_then_closes_its_window(harness: &mut egui_kittest::Harness<'_, SoundApp>, at: egui::Pos2) {
    press_and_release(harness, at, egui::PointerButton::Primary);
    assert_eq!(harness.state().ui.plugin_windows.len(), 1, "a click on a used instrument slot shows its window");
    press_and_release(harness, at, egui::PointerButton::Primary);
    assert!(harness.state().ui.plugin_windows.is_empty(), "a second click closes it");
}

/// A click of `button` at `at`, one frame for the press and one for the release.
fn press_and_release(harness: &mut egui_kittest::Harness<'_, SoundApp>, at: egui::Pos2, button: egui::PointerButton) {
    for pressed in [true, false] {
        harness.input_mut().events.push(Event::PointerButton { pos: at, button, pressed, modifiers: Default::default() });
        harness.step();
    }
}

/// In real frames, populated and empty instrument and insert slots use the active theme's readable palette across
/// light, dark and system modes, and a plugin change leaves the rest of the session and audio pool intact.
#[test]
fn populated_mix_instrument_uses_readable_palette_in_real_frames() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert_eq!(app.ui.theme, ThemeMode::Dark);
    // Keep demo audio loaded for the preservation check while isolating the new strips.
    for track in &mut app.engine.session_mut().tracks {
        track.hidden = true;
    }
    app.run("track.new", json!({"kind": "instrument", "name": "Built-in instrument"})).unwrap();
    let instrument = app.engine.session().edit.selected_tracks[0];
    assert_eq!(app.engine.session().track(instrument).unwrap().instrument.as_ref().unwrap().plugin, "subtractive_synth");
    app.run("mix.insert", json!({"track": instrument.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    app.run("track.new", json!({"kind": "instrument", "name": "Empty instrument"})).unwrap();
    // An unassigned instrument is a supported model state; track.new normally supplies a synth.
    let empty = app.engine.session().edit.selected_tracks[0];
    app.engine.session_mut().track_mut(empty).unwrap().instrument = None;
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "minimal"})).unwrap();
    for section in ["instruments", "inserts_ae"] {
        app.run("view.mix_section", json!({"section": section})).unwrap();
    }
    let session = app.engine.session().clone();
    assert!(!session.pool.is_empty(), "the fixture must include decoded audio");
    let proof_dir = std::env::var_os("SOUNDCRAFT_MIX_PROOF_DIR").map(std::path::PathBuf::from);
    let mut builder = egui_kittest::Harness::builder()
        .with_size(vec2(1600.0, 1000.0))
        .with_pixels_per_point(2.0)
        .with_context_setup(soundcraft_ui_egui::framework::install_headless);
    if proof_dir.is_some() {
        builder = builder.wgpu();
    }
    let mut harness = builder.build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    harness.input_mut().max_texture_side = Some(8192);
    let mut failures = Vec::new();
    for (name, mode, system, light) in [
        ("light", ThemeMode::Light, Some(egui::Theme::Dark), true),
        ("dark", ThemeMode::Dark, Some(egui::Theme::Light), false),
        ("system-light", ThemeMode::System, Some(egui::Theme::Light), true),
        ("system-dark", ThemeMode::System, Some(egui::Theme::Dark), false),
    ] {
        harness.state_mut().run("ui.theme", json!({"mode": mode.id()})).unwrap();
        harness.input_mut().system_theme = system;
        harness.input_mut().events.push(Event::PointerMoved(pos2(1550.0, 950.0)));
        for _ in 0..4 {
            harness.step();
        }
        let ordinary = slot(harness.output(), "SubSynth");
        let insert = slot(harness.output(), "EQ7");
        let palette = if light { soundcraft_ui_egui::theme::Tokens::LIGHT } else { soundcraft_ui_egui::theme::Tokens::DARK };
        let face = palette.insert_face;
        assert!(near(insert.faces, face), "{name}: insert faces {:?}", insert.faces);
        // The empty instrument track's slot sits beside the populated one, drawn as an empty cell.
        let row = ordinary.rect.center().y;
        let empty = harness.output().shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(rect) if rect.fill == palette.rack().panel_slot
                && rect.rect.y_range().contains(row)
                && rect.rect.min.x > ordinary.rect.max.x)
        });
        assert!(empty, "{name}: missing the empty instrument slot");
        assert_eq!(ordinary.text, palette.text);
        if !near(ordinary.faces, insert.faces) || ordinary.border != insert.border {
            failures.push(format!("{name}: instrument {ordinary:?} differs from populated insert {insert:?}"));
        }
        for hovered in [false, true] {
            if hovered {
                harness.input_mut().events.push(Event::PointerMoved(ordinary.rect.center()));
                harness.step();
                harness.step();
            }
            let painted = slot(harness.output(), "SubSynth");
            let ratio = contrast(painted.text, painted.fill);
            println!(
                "{name} hover={hovered}: foreground={:?}, fill={:?}, contrast={ratio:.6}:1, rect={:?}",
                painted.text.to_array(),
                painted.fill.to_array(),
                painted.rect
            );
            if ratio < 4.5 {
                failures.push(format!("{name} hover={hovered}: contrast {ratio:.6}:1 is below 4.5:1"));
            }
            assert!(near(painted.faces, face), "{name} hover={hovered}: faces {:?}", painted.faces);
            if let Some(dir) = &proof_dir {
                harness.render().unwrap().save(dir.join(format!("{name}-{}.png", if hovered { "hover" } else { "ordinary" }))).unwrap();
            }
        }
        assert_eq!(harness.state().ui.theme, mode);
        assert_eq!(harness.state().engine.session(), &session, "appearance and hover must preserve the full session and decoded audio pool");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // Exercise the same painted control's click and picker paths after palette changes: a click shows the
    // instrument in its plugin window and a second click closes it; a right-click opens the picker.
    let at = slot(harness.output(), "SubSynth").rect.center();
    click_opens_then_closes_its_window(&mut harness, at);
    press_and_release(&mut harness, at, egui::PointerButton::Secondary);
    harness.step(); // Let the popup finish its initial sizing pass.
    harness.get_by_label("Built-in").hover();
    harness.step();
    harness.step();
    harness.get_by_label("Drum Synth").click();
    harness.step();
    harness.step();
    let app = harness.state();
    let replacement = app.engine.session().track(instrument).unwrap().instrument.as_ref().unwrap();
    assert_eq!(replacement.plugin, "drum_synth");
    for param in soundcraft_dsp::plugin_info("drum_synth").unwrap().params {
        assert_eq!(replacement.params.get(param.id), Some(&param.default));
    }
    assert_eq!(app.engine.session().edit.selected_tracks, session.edit.selected_tracks);
    assert_eq!(app.engine.session().pool, session.pool);
    assert!(app.ui.plugin_windows.is_empty(), "picking a replacement opens no window");
    harness.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(harness.state().engine.session(), &session);
}

/// The colours of `label` in a track's header in the Edit window, and of the field it is on.
fn header_field(output: &FullOutput, label: &str) -> [Color32; 2] {
    let shapes = || output.shapes.iter().map(|shape| &shape.shape);
    let text = shapes().find_map(|shape| if let Shape::Text(text) = shape { (text.galley.text() == label).then_some(text) } else { None });
    let text = text.unwrap_or_else(|| panic!("missing painted label {label}"));
    let at = text.visual_bounding_rect().center();
    let fields = shapes().filter_map(|shape| if let Shape::Rect(field) = shape { Some(field) } else { None });
    let field = fields.filter(|field| field.fill.a() == 255 && field.rect.contains(at)).min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()));
    [text.galley.job.sections[0].format.color, field.unwrap_or_else(|| panic!("nothing is painted behind {label}")).fill]
}

/// The id that stands for the name of a plugin that isn't installed is text like any other.
#[test]
fn the_id_of_a_plugin_that_is_not_installed_reads_in_its_slot() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap();
    let missing = |id: &str| Some(soundcraft_model::Insert::new(id));
    let keys = &mut app.engine.session_mut().tracks[0];
    keys.height = soundcraft_model::TrackHeight::Large;
    keys.instrument = missing("clap:keys");
    keys.mixer.inserts[0] = missing("clap:on");
    keys.mixer.inserts[1] = missing("clap:off");
    keys.mixer.inserts[1].as_mut().unwrap().bypass = true;
    for section in ["minimal", "instruments", "inserts_ae"] {
        app.run("view.mix_section", json!({"section": section})).unwrap();
    }
    let mut harness = egui_kittest::Harness::builder()
        .with_size(vec2(1600.0, 1000.0))
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        harness.state_mut().run("ui.theme", json!({"mode": mode.id()})).unwrap();
        harness.state_mut().run("window.mix", json!({})).unwrap();
        harness.run_steps(4);
        let mix = ["clap:keys", "clap:on", "clap:off"].map(|id| {
            let painted = slot(harness.output(), id);
            (id, [painted.text, painted.fill])
        });
        harness.state_mut().run("window.edit", json!({})).unwrap();
        harness.run_steps(4);
        let edit = ("clap:keys in the Edit window", header_field(harness.output(), "clap:keys"));
        for (what, [ink, face]) in mix.into_iter().chain([edit]) {
            let ratio = contrast(ink, face);
            assert!(ratio >= 4.5, "{mode:?}, {what}: {ink:?} on {face:?} is {ratio:.2}:1");
        }
    }
}
