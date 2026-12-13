use super::{Color32, Sense, SoundApp, Stroke, Tokens, Ui, json, mono, pos2, vec2};
use std::io::Write as _;

/// Draw plugin windows for instrument and insert slots that still exist, removing closed ones from the list.
pub(super) fn plugin_windows(app: &mut SoundApp, ctx: &egui::Context) {
    let wins = app.ui.plugin_windows.clone();
    let mut keep = Vec::new();
    for (tid, slot) in wins {
        // The instrument slot (an instrument track's instrument) or an insert slot.
        let instrument = slot == soundcraft_mix::INSTRUMENT_SLOT;
        let Some((tname, ins)) = app.engine.session().track(tid).and_then(|t| {
            let ins = if instrument { t.instrument.clone() } else { t.mixer.inserts.get(slot).cloned().flatten() };
            ins.map(|i| (t.name.clone(), i))
        }) else {
            continue;
        };
        let Some(info) = crate::mix_window::plugin_info(&ins.plugin) else { continue };
        let place = if instrument { "instrument".to_string() } else { char::from(b'a'.saturating_add(slot as u8)).to_string() };
        let mut open = true;
        let shown = egui::Window::new(format!("{tname} · {place} · {}", info.name))
            .id(egui::Id::unique(("plugin", tid.0, slot)))
            .open(&mut open)
            .default_width(340.0)
            .default_pos(egui::pos2(ctx.content_rect().width() - 380.0, 120.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Bypass and presets act on insert slots.
                    if !instrument {
                        ui.label(egui::RichText::new(&ins.preset).color(Tokens::current().text_dim));
                        let label = crate::localization::text(if ins.bypass { "BYPASSED" } else { "Bypass" });
                        if ui.button(label).clicked() {
                            let _ = app.run("mix.insert_bypass", json!({"track": tid.0, "slot": slot}));
                        }
                        ui.menu_button(crate::localization::text("Presets v"), |ui| preset_menu(app, ui, tid, slot, info, &ins));
                    }
                    if soundcraft_mix::is_third_party(&ins.plugin) {
                        let open = app.player.as_ref().is_some_and(|p| p.editor_open(tid, slot));
                        let available = app.player.as_ref().is_some_and(|p| p.has_editor(tid, slot));
                        let label = crate::localization::text(if open { "Close Plugin Editor" } else { "Open Plugin Editor" });
                        let resp = ui.add_enabled(available, egui::Button::new(label));
                        let resp = if available {
                            resp
                        } else {
                            resp.on_disabled_hover_text(crate::localization::text("This plugin has no editor of its own, or it is not loaded"))
                        };
                        if resp.clicked()
                            && let Some(p) = &app.player
                        {
                            if open {
                                p.close_editor(tid, slot);
                            } else if let Err(e) = p.open_editor(tid, slot) {
                                app.ui.status = format!("{}: {}", info.name, crate::localization::error_text(&e.to_string()));
                            }
                        }
                        if open && ui.button(crate::localization::text("Capture Thumbnail")).clicked() {
                            let slot_param = if instrument { json!("instrument") } else { json!(slot) };
                            if let Err(e) = app.run("ui.plugin_thumbnail", json!({"track": tid.0, "slot": slot_param})) {
                                app.ui.status = crate::localization::error_text(&e);
                            }
                        }
                    }
                });
                if instrument && soundcraft_mix::is_third_party(&ins.plugin) {
                    // A hosted instrument keeps its sounds and settings in its own editor.
                    ui.label(
                        egui::RichText::new(crate::localization::text("Load and edit sounds in the plugin's own editor."))
                            .color(Tokens::current().text_dim),
                    );
                    return;
                }
                if instrument && ins.plugin == crate::sampler_window::SAMPLER {
                    crate::sampler_window::sample_strip(app, ui, tid, &ins);
                    ui.add_space(4.0);
                }
                if info.id == "eq_7band" || info.id == "eq_1band" {
                    eq_curve(ui, info.id, &ins);
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new(("pg", tid.0, slot)).num_columns(3).show(ui, |ui| {
                        // Built-in parameters are translated; a third-party plugin supplies its own names.
                        let localize_params = !soundcraft_mix::is_third_party(&ins.plugin);
                        for p in info.params {
                            let v = ins.params.get(p.id).copied().unwrap_or(p.default);
                            let label_text = if localize_params { crate::localization::text(p.name) } else { p.name };
                            let label = ui.label(label_text);
                            let mut x = v;
                            let resp = if !p.choices.is_empty() {
                                let mut idx = x.round().max(0.0) as usize;
                                let selected = p.choices.get(idx).copied().unwrap_or("?");
                                let selected_text = if localize_params { crate::localization::text(selected) } else { selected };
                                let r = egui::ComboBox::from_id_salt(("pc", tid.0, slot, p.id)).selected_text(selected_text).show_ui(ui, |ui| {
                                    for (i, c) in p.choices.iter().enumerate() {
                                        let choice_text = if localize_params { crate::localization::text(c) } else { c };
                                        ui.selectable_value(&mut idx, i, choice_text);
                                    }
                                });
                                x = idx as f32;
                                // An Alt-click (Option-click on a Mac) returns the choice to its
                                // default, as on the sliders, instead of opening the list.
                                if r.response.clicked() && ui.input(|i| i.modifiers.alt) {
                                    x = p.default;
                                    egui::Popup::close_all(ui.ctx());
                                }
                                r.response
                            } else {
                                let mut wide = f64::from(x);
                                let mut sl = crate::widgets::FineSlider::new(&mut wide, f64::from(p.min)..=f64::from(p.max))
                                    .id_salt(p.id)
                                    .show_value(false)
                                    .default_value(f64::from(p.default));
                                if instrument && crate::sampler_window::whole_number(&ins.plugin, p.id) {
                                    sl = sl.integer();
                                }
                                if p.taper == soundcraft_dsp::Taper::Log && p.min > 0.0 {
                                    sl = sl.logarithmic(true);
                                }
                                let r = sl.show(ui);
                                x = wide as f32;
                                r
                            };
                            // The grid cell's painted label is not an accesskit name; tie the
                            // combo box or slider to it so screen readers and label queries find it.
                            let resp = resp.labelled_by(label.id);
                            if (x - v).abs() > f32::EPSILON && instrument {
                                let _ = app.engine.execute_merged(
                                    "mix.instrument_param",
                                    &json!({"track": tid.0, "param": p.id, "value": x}),
                                    &format!("instrument_param:{}:{}", tid.0, p.id),
                                );
                            } else if (x - v).abs() > f32::EPSILON {
                                let _ = app.engine.execute_merged(
                                    "mix.insert_param",
                                    &json!({"track": tid.0, "slot": slot, "param": p.id, "value": x}),
                                    &format!("param:{}:{slot}:{}", tid.0, p.id),
                                );
                                if let Some(pl) = &app.player {
                                    // Keep the plugin's own editor in step.
                                    pl.editor_set_param(tid, slot, p.id, x);
                                }
                            }
                            let _ = resp;
                            let shown = if instrument {
                                crate::sampler_window::format_param(&ins.plugin, p, x)
                            } else {
                                app.player.as_ref().and_then(|pl| pl.editor_value_text(tid, slot, p.id, x)).unwrap_or_else(|| p.format(x))
                            };
                            ui.label(egui::RichText::new(shown).font(mono(11.0)));
                            ui.end_row();
                        }
                    });
                });
            });
        if let Some(w) = shown
            && instrument
            && ins.plugin == crate::sampler_window::SAMPLER
        {
            crate::sampler_window::drop_target(app, ctx, w.response.rect, tid);
        }
        if open {
            keep.push((tid, slot));
        }
    }
    app.ui.plugin_windows = keep;
}

fn eq_curve(ui: &mut Ui, id: &str, ins: &soundcraft_model::Insert) {
    let t = Tokens::current();
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width().max(300.0), 110.0), Sense::hover());
    ui.painter().rect_filled(r, 4.0, Color32::from_rgb(14, 18, 22));
    let n = 160;
    let freqs: Vec<f32> = (0..n).map(|i| 20.0 * 1000f32.powf(i as f32 / (n - 1) as f32)).collect();
    let params: Vec<(&str, f32)> = ins.params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let resp = if id == "eq_7band" {
        soundcraft_dsp::eq7_response(&params, &freqs, 48_000.0)
    } else {
        soundcraft_dsp::eq1_response(&params, &freqs, 48_000.0)
    };
    for db in [-12.0f32, 0.0, 12.0] {
        let y = r.center().y - db / 18.0 * r.height() * 0.5;
        ui.painter().line_segment([pos2(r.min.x, y), pos2(r.max.x, y)], Stroke::new(1.0, Color32::from_rgb(40, 50, 60)));
    }
    let pts: Vec<egui::Pos2> = resp
        .iter()
        .enumerate()
        .map(|(i, db)| pos2(r.min.x + r.width() * i as f32 / (n - 1) as f32, r.center().y - db.clamp(-18.0, 18.0) / 18.0 * r.height() * 0.5))
        .collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(2.0, t.counter_text)));
}

/// Folder for a plugin's user presets.
/// The settings of a built-in plugin's preset that recall applies: the ones the plugin still has, with a number for a
/// value. Old presets can carry others; the rest still apply without them.
pub(crate) fn recallable(
    info: &soundcraft_dsp::PluginInfo,
    params: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    params
        .iter()
        .filter(|(k, val)| info.params.iter().any(|pi| pi.id == k.as_str()) && val.as_f64().is_some_and(f64::is_finite))
        .map(|(k, val)| (k.clone(), val.clone()))
        .collect()
}

pub(crate) fn preset_dir(app: &SoundApp, plugin: &str) -> Option<std::path::PathBuf> {
    app.preset_dir.as_ref().map(|d| d.join(crate::preset_folder_name(plugin)))
}

/// Write a preset without following a link, so a Nightly profile cannot write outside itself: the
/// plugin's folder must be a real directory and the preset file a real file (or absent). The body is
/// staged in the same folder and renamed over the name, which replaces a link there instead of
/// writing through it.
/// Checks a preset folder before presets in it are listed, read, written, renamed or deleted: a real folder (not a
/// link to somewhere else) that the automation roots in force let this caller read, or with `write` change.
pub(crate) fn preset_folder_ok(dir: &std::path::Path, write: bool) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(std::io::Error::other("the preset folder is not a directory"));
    }
    let allowed = if write { soundcraft_engine::file_access::check_write(dir) } else { soundcraft_engine::file_access::check_read(dir) };
    allowed.map_err(std::io::Error::other)
}

/// An existing preset's file, checked as [`preset_folder_ok`] does and to be a regular file, not a link.
/// The presets in a plugin's folder: its regular `.json` files (not a folder or link of that name, which no pick
/// could load), by name, unsorted. None from a folder [`preset_folder_ok`] refuses.
pub(crate) fn preset_names(dir: &std::path::Path) -> Vec<String> {
    if preset_folder_ok(dir, false).is_err() {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| p.file_stem().and_then(std::ffi::OsStr::to_str).map(str::to_string))
        .filter(|n| !n.starts_with('.'))
        .collect()
}

pub(crate) fn preset_file(dir: &std::path::Path, name: &str, write: bool) -> std::io::Result<std::path::PathBuf> {
    preset_folder_ok(dir, write)?;
    let file = dir.join(format!("{name}.json"));
    if !std::fs::symlink_metadata(&file)?.file_type().is_file() {
        return Err(std::io::Error::other("the preset is not a regular file"));
    }
    Ok(file)
}

pub(crate) fn save_preset(dir: &std::path::Path, name: &str, body: &serde_json::Value) -> std::io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            soundcraft_engine::file_access::check_write(dir).map_err(std::io::Error::other)?;
            std::fs::create_dir_all(dir)?;
        }
        Err(error) => return Err(error),
    }
    preset_folder_ok(dir, true)?;
    let target = dir.join(format!("{name}.json"));
    if std::fs::symlink_metadata(&target).is_ok_and(|meta| !meta.file_type().is_file()) {
        return Err(std::io::Error::other("the preset is not a regular file"));
    }
    let staged = dir.join(format!(".{name}.json.{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&staged)?;
    if let Err(error) = file.write_all(body.to_string().as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(&staged);
        return Err(error);
    }
    drop(file);
    // A failed move leaves no staged copy behind, so the next save can stage again.
    std::fs::rename(&staged, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}

/// Renames a preset file without ever replacing one at `to`, even one that appears meanwhile: linked under the new
/// name (which fails when it exists), then unlinked from the old. Where the file system has no links, it is copied
/// to a file made new under that name (which fails the same way), then the old one is removed.
pub(crate) fn rename_preset(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from).inspect_err(|_| {
            let _ = std::fs::remove_file(to);
        }),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => copy_to_new(from, to, || {}),
    }
}

/// Moves a file's bytes to `to`, which is made new (refused if anything is there, however it got there), then
/// removes `from`. A failure on the way leaves `from` as it was and no half-written `to`. When `from` changed after
/// the copy (another window saved it), it isn't removed: both files are kept and the error says so.
/// `before_remove` runs between the copy and the check (a test changes `from` there).
fn copy_to_new(from: &std::path::Path, to: &std::path::Path, before_remove: impl FnOnce()) -> std::io::Result<()> {
    use std::io::Write;
    let bytes = std::fs::read(from)?;
    let mut out = std::fs::File::create_new(to)?;
    if let Err(error) = out.write_all(&bytes).and_then(|()| out.sync_all()) {
        drop(out);
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    drop(out);
    before_remove();
    if std::fs::read(from)? != bytes {
        return Err(std::io::Error::other("the preset was saved again while it was being renamed; both copies are kept"));
    }
    std::fs::remove_file(from).inspect_err(|_| {
        let _ = std::fs::remove_file(to);
    })
}

/// Factory default plus user presets for a plugin insert; user presets need a desktop preset directory.
fn preset_menu(
    app: &mut SoundApp,
    ui: &mut Ui,
    tid: soundcraft_model::TrackId,
    slot: usize,
    info: &soundcraft_dsp::PluginInfo,
    ins: &soundcraft_model::Insert,
) {
    if ui.button(crate::localization::text("<factory default>")).clicked() {
        let defaults: serde_json::Map<String, serde_json::Value> = info.params.iter().map(|p| (p.id.to_string(), json!(p.default))).collect();
        let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": defaults, "preset": "<factory default>"}));
        ui.close();
    }
    let Some(dir) = preset_dir(app, info.id) else {
        ui.label(crate::localization::text("User presets need the desktop app."));
        return;
    };
    // Listed only from a real folder the automation roots in force allow.
    let mut names = preset_names(&dir);
    names.sort();
    for n in &names {
        if ui.button(n).clicked() {
            if let Ok(file) = preset_file(&dir, n, false)
                && let Ok(text) = std::fs::read_to_string(file)
                && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
            {
                // Old presets may carry parameters the plugin no longer exposes; drop them so recall succeeds.
                let params = v.get("params").and_then(serde_json::Value::as_object).map(|p| recallable(info, p)).unwrap_or_default();
                let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": params, "preset": n}));
            }
            ui.close();
        }
    }
    ui.separator();
    let key = egui::Id::unique(("preset_name", tid.0, slot));
    let mut name: String = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_else(|| format!("{} preset", info.name));
    ui.horizontal(|ui| {
        crate::widgets::named_text_field(
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0)),
            crate::localization::text("Preset name"),
        );
        if ui.button(crate::localization::text("Save")).clicked() {
            let clean = soundcraft_engine::io::sanitize_name(&name);
            let body = json!({"format": "soundcraft-plugin-preset", "plugin": info.id, "params": ins.params});
            let ok = save_preset(&dir, &clean, &body).is_ok();
            app.ui.status = if ok {
                crate::localized_format!("Saved preset {clean}", clean = clean)
            } else {
                crate::localization::text("Could not save the preset").into()
            };
            if ok {
                let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": {}, "preset": clean}));
                // The open pickers (Browser, Slot panel) list the new preset too.
                app.plugin_browser.stale = true;
            }
        }
    });
    ui.ctx().memory_mut(|m| m.data.insert_temp(key, name));
}

#[cfg(test)]
mod tests {
    /// The no-links way of renaming a preset moves it, and never writes over a file already at the new name.
    #[test]
    fn a_preset_copied_to_its_new_name_never_replaces_one_there() {
        let dir = std::env::temp_dir().join(format!("sc-preset-copy-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("A.json"), dir.join("B.json"), dir.join("C.json"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        assert!(super::copy_to_new(&a, &b, || {}).is_err(), "B is there");
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()), "both as they were");
        super::copy_to_new(&a, &c, || {}).unwrap();
        assert!(!a.exists(), "moved away");
        assert_eq!(std::fs::read(&c).unwrap(), b"a".to_vec(), "with its bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preset saved again between the copy and the removal isn't removed: the newer save and the copy both stay.
    #[test]
    fn a_preset_saved_during_the_copy_is_kept() {
        let dir = std::env::temp_dir().join(format!("sc-preset-copy-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("A.json"), dir.join("B.json"));
        std::fs::write(&a, b"old").unwrap();
        let err = super::copy_to_new(&a, &b, || std::fs::write(&a, b"newer save").unwrap()).unwrap_err();
        assert!(err.to_string().contains("both copies are kept"), "{err}");
        assert_eq!(std::fs::read(&a).unwrap(), b"newer save".to_vec(), "the newer save stays");
        assert_eq!(std::fs::read(&b).unwrap(), b"old".to_vec(), "beside the copy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
