use egui::{Color32, FullOutput, Shape, epaint::TextShape, vec2};
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::{
    Services, SoundApp,
    theme::{ThemeMode, Tokens},
};

const SCALE: [&str; 10] = ["12", "6", "0", "5", "10", "15", "20", "30", "40", "60"];

// The palette is process-wide, so tests in this file take turns.
static PALETTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn mix(mode: ThemeMode) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.session_mut().edit.selected_tracks.clear();
    // Fader caps at the bottom, clear of the scale.
    for track in &mut app.engine.session_mut().tracks {
        track.mixer.volume_db = -144.0;
    }
    app.run("window.mix", json!({})).unwrap();
    app.run("ui.theme", json!({"mode": mode.id()})).unwrap();
    let mut harness =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    for _ in 0..4 {
        harness.step();
    }
    harness
}

fn texts<'a>(output: &'a FullOutput, keep: impl Fn(&TextShape) -> bool + 'a) -> impl Iterator<Item = &'a TextShape> + 'a {
    output.shapes.iter().filter_map(move |shape| match &shape.shape {
        Shape::Text(text) if keep(text) => Some(text),
        _ => None,
    })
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

#[test]
fn fader_scale_numbers_are_readable_and_clear_of_their_ticks() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    for (mode, palette) in [(ThemeMode::Dark, Tokens::DARK), (ThemeMode::Light, Tokens::LIGHT)] {
        let harness = mix(mode);
        let output = harness.output();
        let numbers: Vec<_> =
            texts(output, |t| t.galley.job.sections[0].format.font_id.size == 8.0 && SCALE.contains(&t.galley.job.text.as_str())).collect();
        assert!(numbers.len() >= SCALE.len() * 2, "{mode:?}: found {} scale numbers", numbers.len());
        for number in numbers {
            let color = number.override_text_color.unwrap_or(number.galley.job.sections[0].format.color);
            let ratio = contrast(color, palette.rack().body);
            assert!(ratio >= 4.5, "{mode:?}: scale number {:?} contrast {ratio:.2}:1", number.galley.job.text);
            let glyphs = number.visual_bounding_rect();
            for shape in &output.shapes {
                if let Shape::LineSegment { points: [a, b], .. } = &shape.shape {
                    let crosses = a.y == b.y && glyphs.y_range().contains(a.y) && a.x.min(b.x) < glyphs.max.x && a.x.max(b.x) > glyphs.min.x;
                    assert!(!crosses, "{mode:?}: a tick runs through {:?}", number.galley.job.text);
                }
            }
        }
    }
}

#[test]
fn stereo_strips_line_up_with_mono_strips() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    let harness = mix(ThemeMode::Dark);
    let solo_keys: Vec<f32> = texts(harness.output(), |t| t.galley.job.text == "S").map(|t| t.visual_bounding_rect().center().y).collect();
    assert!(solo_keys.len() >= 6, "found {} solo keys", solo_keys.len());
    let (top, bottom) = solo_keys.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &y| (lo.min(y), hi.max(y)));
    assert!(bottom - top < 0.5, "solo keys span {top}..{bottom}");
}

/// The meter stands beside the whole of the fader's travel, from above its top mark to below its last.
#[test]
fn the_meter_spans_the_faders_travel() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    let harness = mix(ThemeMode::Dark);
    let numbers: Vec<_> = texts(harness.output(), |t| t.galley.job.sections[0].format.font_id.size == 8.0)
        .map(|t| (t.galley.job.text.as_str(), t.galley.rect.translate(t.pos.to_vec2())))
        .collect();
    let fader_tops: Vec<_> = numbers.iter().filter(|(text, _)| *text == "12").map(|(_, r)| *r).collect();
    assert!(fader_tops.len() >= 6, "found {} fader scales", fader_tops.len());
    for top in fader_tops {
        let meter = |mark: &str| {
            let beside = |r: &egui::Rect| r.min.x > top.max.x + 16.0 && r.min.x < top.max.x + 60.0;
            numbers.iter().find(|(text, r)| *text == mark && beside(r)).unwrap_or_else(|| panic!("no meter {mark} beside {top:?}")).1
        };
        // The fader's own lowest number, in the column of its top one.
        let low = numbers.iter().filter(|(_, r)| (r.max.x - top.max.x).abs() < 1.0).map(|(_, r)| r.center().y).fold(f32::MIN, f32::max);
        assert!(low > top.center().y, "no fader scale under {top:?}");
        assert!(meter("0").center().y <= top.center().y, "the meter starts under the fader's top mark {top:?}");
        assert!(meter("60").center().y >= low, "the meter ends over the fader's last mark at {low}");
    }
}

#[test]
fn narrow_strips_show_ticks_without_numbers() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    let mut harness = mix(ThemeMode::Dark);
    harness.state_mut().ui.narrow_mix = true;
    for _ in 0..3 {
        harness.step();
    }
    let numbers = texts(harness.output(), |t| t.galley.job.sections[0].format.font_id.size == 8.0 && SCALE.contains(&t.galley.job.text.as_str()));
    assert_eq!(numbers.count(), 0);
}

/// A language with a long word for pan leaves the word out rather than cut the value.
#[test]
fn a_mono_strips_pan_value_is_whole_in_every_language() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    let mut harness = mix(ThemeMode::Dark);
    harness.state_mut().run("mix.pan", json!({"track": "Kick", "pan": -1.0})).unwrap();
    for language in soundcraft_ui_egui::localization::Language::ALL {
        for narrow in [false, true] {
            harness.state_mut().ui.language = language;
            harness.state_mut().ui.narrow_mix = narrow;
            harness.run_steps(3);
            let values: Vec<_> = (harness.output().shapes.iter())
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.job.text == "100" => Some((s.clip_rect, t.visual_bounding_rect())),
                    _ => None,
                })
                .collect();
            assert!(!values.is_empty(), "no pan value in {language:?}");
            for (clip, value) in values {
                assert!(clip.contains_rect(value), "{language:?}, narrow {narrow}: {value:?} is cut by {clip:?}");
            }
        }
    }
}

/// Strips without pan controls, or with a surround panner, which is taller than the knobs, keep their faders level too.
#[test]
fn every_kind_of_strip_has_its_controls_level() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    let mut harness = mix(ThemeMode::Dark);
    for new in [json!({"name": "Six", "format": "5.1"}), json!({"kind": "vca"}), json!({"kind": "midi"}), json!({"kind": "folder"})] {
        harness.state_mut().run("track.new", new).unwrap();
    }
    for main in ["stereo", "5.1"] {
        harness.state_mut().run("setup.main_format", json!({"format": main})).unwrap();
        for narrow in [false, true] {
            harness.state_mut().ui.narrow_mix = narrow;
            harness.run_steps(4);
            let mutes: Vec<f32> = texts(harness.output(), |t| t.galley.job.text == "M").map(|t| t.visual_bounding_rect().center().y).collect();
            assert!(mutes.len() >= 10, "found {} mute keys", mutes.len());
            let (top, bottom) = mutes.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &y| (lo.min(y), hi.max(y)));
            assert!(bottom - top < 0.5, "{main}, narrow {narrow}: mute keys span {top}..{bottom}");
        }
    }
}

/// An inactive track's name is dimmed, but still reads, also on the white plate of a selected track.
#[test]
fn an_inactive_tracks_name_reads_selected_or_not() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    for (mode, palette) in [(ThemeMode::Dark, Tokens::DARK), (ThemeMode::Light, Tokens::LIGHT)] {
        let mut harness = mix(mode);
        let kick = harness.state().engine.session().track_by_name("Kick").unwrap().id;
        harness.state_mut().run("track.make_inactive", json!({"tracks": ["Kick"], "inactive": true})).unwrap();
        for (selected, plate) in [(vec![], palette.rack().ground), (vec![kick], palette.name_field_sel)] {
            harness.state_mut().engine.session_mut().edit.selected_tracks = selected;
            harness.run_steps(3);
            let name = texts(harness.output(), |t| t.galley.job.text == "Kick" && t.galley.job.sections[0].format.italics).last().expect("the name");
            let ratio = contrast(name.galley.job.sections[0].format.color, plate);
            assert!(ratio >= 4.5, "{mode:?}, on {plate:?}: {ratio:.2}:1");
        }
    }
}

/// A slim meter's clip light is cleared by a click beside it too.
#[test]
fn a_mono_strips_clip_light_is_cleared_from_beside_its_slim_meter() {
    use egui_kittest::kittest::Queryable;
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    for narrow in [false, true] {
        let mut harness = mix(ThemeMode::Dark);
        harness.state_mut().ui.narrow_mix = narrow;
        let kick = harness.state().engine.session().track_by_name("Kick").unwrap().id;
        harness.state_mut().meters.entry(kick).or_default().clip = true;
        harness.run_steps(3);
        let light = harness.get_by_label("Kick clip light").rect();
        let at = egui::pos2(light.max.x - 18.0, light.center().y);
        for pressed in [true, false] {
            harness.event(egui::Event::PointerMoved(at));
            harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            harness.run_steps(2);
        }
        assert!(!harness.state().meters[&kick].clip, "narrow {narrow}: {light:?}");
        assert!(light.min.x >= harness.get_by_label("Kick level").rect().max.x, "narrow {narrow}: over the fader");
    }
}

/// The labels under the surround panner read on the strip they stand on.
#[test]
fn a_surround_panners_labels_read_on_the_strip() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    for (mode, palette) in [(ThemeMode::Dark, Tokens::DARK), (ThemeMode::Light, Tokens::LIGHT)] {
        let mut harness = mix(mode);
        harness.state_mut().run("setup.main_format", json!({"format": "7.1.4"})).unwrap();
        harness.run_steps(4);
        for label in ["div", "z"] {
            let text = texts(harness.output(), |t| t.galley.job.text == label).next().unwrap_or_else(|| panic!("no {label}"));
            let ratio = contrast(text.override_text_color.unwrap_or(text.galley.job.sections[0].format.color), palette.rack().body);
            assert!(ratio >= 4.5, "{mode:?}, {label}: {ratio:.2}:1");
        }
    }
}

/// A lit clip light shows its red on the thin bars of a many-channel meter too.
#[test]
fn a_many_channel_strips_clip_light_shows_when_lit() {
    let _palette = PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    for narrow in [false, true] {
        let mut harness = mix(ThemeMode::Dark);
        harness.state_mut().ui.narrow_mix = narrow;
        harness.state_mut().run("track.new", json!({"name": "Dome", "format": "7.1.4"})).unwrap();
        let dome = harness.state().engine.session().track_by_name("Dome").unwrap().id;
        let red = |h: &Harness<'_, SoundApp>| {
            let lit =
                |s: &&egui::epaint::ClippedShape| matches!(&s.shape, Shape::Rect(r) if r.fill == Tokens::DARK.meter_red && r.rect.width() > 0.5);
            h.output().shapes.iter().filter(lit).count()
        };
        harness.run_steps(3);
        let before = red(&harness);
        harness.state_mut().meters.entry(dome).or_default().clip = true;
        harness.run_steps(3);
        assert!(red(&harness) > before, "narrow {narrow}: no red light");
    }
}
