//! A session file with damaged view values (zoom, scroll, selection, grid) opens and draws.

use egui::{Pos2, RawInput, Rect, vec2};
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

/// JSON pointers to every number in `v`.
pub fn numbers(v: &Value, path: String, out: &mut Vec<String>) {
    match v {
        Value::Number(_) => out.push(path),
        Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| numbers(x, format!("{path}/{i}"), out)),
        Value::Object(o) => o.iter().for_each(|(k, x)| numbers(x, format!("{path}/{k}"), out)),
        _ => {}
    }
}

pub fn draw(ctx: &egui::Context, app: &mut SoundApp) {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), ..Default::default() };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
}

#[test]
fn damaged_view_values_draw() {
    let demo = soundcraft_engine::demo::demo_engine();
    let mut good = serde_json::to_value(demo.session()).unwrap();
    good["edit"]["grid_lines"] = json!(true);
    let mut paths = Vec::new();
    numbers(&good["edit"], "/edit".into(), &mut paths);
    let mut cases = Vec::new();
    for path in &paths {
        // 3e38 fits the 32-bit values, which refuse 1e300.
        let ends = if good.pointer(path).unwrap().is_f64() {
            vec![json!(1e300), json!(3e38), json!(-3e38), json!(1e-300)]
        } else {
            vec![json!(i64::MAX), json!(i64::MIN)]
        };
        cases.extend(ends.into_iter().map(|value| (path.clone(), value)));
    }
    // The demo's Grid is a note value, with no number to damage.
    for value in [1e300, 1e-300, -1.0] {
        cases.push(("/edit/grid".into(), json!({"Seconds": value})));
    }
    for value in [i64::MAX, 1, 0, i64::MIN] {
        cases.push(("/edit/grid".into(), json!({"Samples": value})));
    }

    let (mut opened, mut failed) = (0, Vec::new());
    for (path, value) in &cases {
        let mut v = good.clone();
        *v.pointer_mut(path).unwrap() = value.clone();
        // A value its field can't hold makes the file unreadable, which is an error, not a crash.
        let Ok(mut s) = soundcraft_model::Session::from_json(&v.to_string()) else { continue };
        s.pool = demo.session().pool.clone();
        opened += 1;
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // A context of its own: a panic while drawing leaves one unusable for the next case.
            let ctx = egui::Context::default();
            soundcraft_ui_egui::framework::install_headless(&ctx);
            let mut app = SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default());
            draw(&ctx, &mut app);
            draw(&ctx, &mut app);
        }));
        if drawn.is_err() {
            failed.push(format!("{path} = {value}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
    assert!(opened * 2 > cases.len(), "most damaged sessions should still open: {opened} of {}", cases.len());
}
