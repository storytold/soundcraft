//! Setup › Phone Mixer: the switch, the code to scan, and the phones that were paired.

use super::musician;
use super::server::{self, lock};
use crate::SoundApp;
use crate::localization::text;
use egui::RichText;
use orion_model::{OutputPath, Route};

const PICTURE: f32 = 190.0;

pub(crate) fn open(app: &mut SoundApp, value: Option<bool>) -> serde_json::Value {
    app.phone.open = value.unwrap_or(!app.phone.open);
    app.phone.addresses = if app.phone.open { server::addresses() } else { Vec::new() };
    serde_json::json!({"value": app.phone.open})
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open_now = app.phone.open;
    if !open_now {
        app.phone.picture = None;
        return;
    }
    let window = crate::window_style::window(text("Phone Mixer"))
        .id(egui::Id::unique("Phone Mixer"))
        .default_pos(ctx.content_rect().center() - egui::vec2(230.0, 250.0));
    let shown = window.open(&mut open_now).resizable(false).default_width(460.0).show(ctx, |ui| {
        ui.set_width(460.0);
        contents(app, ui);
    });
    crate::panels::escape_window(ctx, &shown, &mut open_now);
    if !open_now {
        open(app, Some(false));
    }
}

fn contents(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.label(text("Mixes this session from a phone or tablet on the same Wi-Fi, in its browser. The sound stays on this computer."));
    ui.add_space(6.0);
    let mut on = app.ui.phones.on;
    if ui.checkbox(&mut on, text("Allow phones on the local network")).changed() {
        let _ = super::run(app, &serde_json::json!({"on": on}));
        app.phone.addresses = server::addresses();
    }
    if let Some(why) = &app.phone.trouble {
        ui.colored_label(ui.visuals().error_fg_color, crate::localized_format!("The phone mixer can't start: {why}", why = why));
    }
    if app.phone.server.is_some() {
        ui.add_space(6.0);
        what_it_opens(app, ui);
        connect(app, ui);
    }
    ui.separator();
    headphones(app, ui);
    ui.separator();
    phones(app, ui);
}

/// The address and the code, to scan or to type.
fn connect(app: &mut SoundApp, ui: &mut egui::Ui) {
    let Some(server) = &app.phone.server else { return };
    let code = lock(&server.shared.pairing).code.clone();
    let Some(ip) = app.phone.addresses.get(app.phone.address).or(app.phone.addresses.first()).copied() else {
        ui.label(text("This computer isn't on a local network."));
        if ui.button(text("Look Again")).clicked() {
            app.phone.addresses = server::addresses();
        }
        return;
    };
    let address = format!("http://{ip}:{}", server.port);
    let Some(code) = code else { return };
    let link = format!("{address}/#code={code}");
    if app.phone.picture.as_ref().is_none_or(|(l, _)| *l != link)
        && let Some(picture) = picture(&link)
    {
        let texture = ui.ctx().load_texture("phone-mixer-code", picture, egui::TextureOptions::NEAREST);
        app.phone.picture = Some((link, texture));
    }
    ui.horizontal_top(|ui| {
        if let Some((_, texture)) = &app.phone.picture {
            let image =
                egui::Image::new(texture).fit_to_exact_size(egui::vec2(PICTURE, PICTURE)).alt_text(text("QR code that opens the mixer on a phone"));
            ui.add(image);
        }
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.label(text("Point the phone's camera at this code. Or open this address in its browser:"));
            ui.add_space(4.0);
            ui.label(RichText::new(&address).monospace().size(14.0));
            ui.add_space(4.0);
            ui.label(text("and type this code there:"));
            let spaced = format!("{} {}", code.get(..3).unwrap_or_default(), code.get(3..).unwrap_or_default());
            ui.label(RichText::new(spaced).monospace().size(24.0).strong());
            ui.add_space(4.0);
            ui.label(RichText::new(text("Each code pairs one phone, while this window is open.")).weak());
            networks(app, ui);
        });
    });
}

/// Whether the code opens the whole console or a musician's headphones.
fn what_it_opens(app: &mut SoundApp, ui: &mut egui::Ui) {
    let names: Vec<String> = musician::mixes(app).map(|t| t.name.clone()).collect();
    if app.phone.whose.as_ref().is_some_and(|w| !names.contains(w)) {
        app.phone.whose = None;
    }
    if names.is_empty() {
        return;
    }
    let called = |whose: &Option<String>| {
        whose.as_ref().map_or_else(|| text("The whole console").to_owned(), |n| crate::localized_format!("{name}'s headphones", name = n))
    };
    ui.horizontal(|ui| {
        let label = ui.label(text("This code opens:"));
        let now = called(&app.phone.whose);
        let combo = egui::ComboBox::from_id_salt("phone-opens").width(230.0).selected_text(now).show_ui(ui, |ui| {
            for whose in std::iter::once(None).chain(names.into_iter().map(Some)) {
                let name = called(&whose);
                ui.selectable_value(&mut app.phone.whose, whose, name);
            }
        });
        combo.response.labelled_by(label.id);
    });
    ui.add_space(4.0);
}

fn pair_name(first: u16) -> String {
    crate::localized_format!("Outputs {pair}", pair = format!("{}-{}", first + 1, first + 2))
}

/// The pairs of outputs of the audio device that nothing plays on yet, by their first one.
fn free_pairs(app: &SoundApp) -> Vec<u16> {
    let wide = app.player.as_ref().map_or(0, |p| p.device_max_channels.max(p.device_channels));
    let s = app.engine.session();
    let main = s.outputs.first();
    let taken = |first: u16| {
        let on = |o: &OutputPath| {
            usize::from(first) + 2 > usize::from(o.first_channel) && usize::from(first) < usize::from(o.first_channel) + o.format.channels()
        };
        let plays = |o: &&OutputPath| musician::mixes(app).any(|t| t.mixer.output == Route::Hardware(o.name.clone()));
        main.is_some_and(on) || s.outputs.iter().filter(plays).any(on)
    };
    (0..wide / 2).map(|pair| pair * 2).filter(|first| !taken(*first)).collect()
}

/// The musicians' headphones: those there are, and a new one.
fn headphones(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.label(RichText::new(text("Musicians' headphones")).strong());
    ui.label(RichText::new(text("Each musician sets the levels in their own headphones, and nothing else. The main mix doesn't change.")).weak());
    let mixes: Vec<(u64, String, String)> =
        musician::mixes(app).map(|t| (t.id.0, t.name.clone(), crate::mix_window::output_name(app, &t.mixer.output))).collect();
    for (id, name, output) in mixes {
        ui.horizontal(|ui| {
            ui.label(&name);
            ui.label(RichText::new(output).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let key = |ui: &mut egui::Ui, says: &str, whole: String| {
                    let b = ui.button(text(says));
                    b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &whole));
                    b.clicked()
                };
                if key(ui, "Delete", crate::localized_format!("Delete {name}'s headphones", name = name)) {
                    let _ = app.run("mix.headphones_delete", serde_json::json!({"track": id}));
                }
                if key(ui, "As the Main Mix", crate::localized_format!("Set {name}'s headphones as the main mix", name = name)) {
                    let all: Vec<u64> = app.engine.session().tracks.iter().map(|t| t.id.0).collect();
                    let _ = app.run("mix.headphone_mix", serde_json::json!({"tracks": all, "output": name, "reset": true}));
                }
            });
        });
    }
    let free = free_pairs(app);
    let Some(first) = free.first().copied() else {
        ui.label(text("The audio device has no other pair of outputs free. Each pair of headphones needs one, beside the speakers'."));
        return;
    };
    if !free.contains(&app.phone.new_mix.1) {
        app.phone.new_mix.1 = first;
    }
    ui.horizontal(|ui| {
        let name = egui::TextEdit::singleline(&mut app.phone.new_mix.0).hint_text(text("Musician's name")).desired_width(150.0);
        let name = ui.add(name);
        name.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, text("Musician's name")));
        let combo = egui::ComboBox::from_id_salt("phone-new-pair").selected_text(pair_name(app.phone.new_mix.1)).show_ui(ui, |ui| {
            for first in free {
                ui.selectable_value(&mut app.phone.new_mix.1, first, pair_name(first));
            }
        });
        combo.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, text("Outputs of the headphones")));
        let entered = name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let named = !app.phone.new_mix.0.trim().is_empty();
        if (ui.add_enabled(named, egui::Button::new(text("Add"))).clicked() || entered) && named {
            let (name, first) = app.phone.new_mix.clone();
            if let Ok(made) = app.run("mix.headphones_new", serde_json::json!({"name": name.trim(), "first_channel": first})) {
                app.phone.new_mix.0.clear();
                app.phone.whose = made["name"].as_str().map(str::to_owned);
            }
        }
    });
}

/// Which network, when the computer is on more than one.
fn networks(app: &mut SoundApp, ui: &mut egui::Ui) {
    let all = app.phone.addresses.clone();
    if all.len() < 2 {
        return;
    }
    let label = ui.label(text("The page doesn't open? Try another network:"));
    let now = all.get(app.phone.address).map(ToString::to_string).unwrap_or_default();
    let combo = egui::ComboBox::from_id_salt("phone-network").selected_text(now).show_ui(ui, |ui| {
        for (i, ip) in all.iter().enumerate() {
            ui.selectable_value(&mut app.phone.address, i, ip.to_string());
        }
    });
    combo.response.labelled_by(label.id);
}

fn picture(link: &str) -> Option<egui::ColorImage> {
    const EDGE: i32 = 4;
    let code = qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Medium).ok()?;
    let side = code.size() + 2 * EDGE;
    let dots = (0..side).flat_map(|y| (0..side).map(move |x| (x, y)));
    let pixels = dots.map(|(x, y)| if code.get_module(x - EDGE, y - EDGE) { egui::Color32::BLACK } else { egui::Color32::WHITE }).collect();
    let side = usize::try_from(side).ok()?;
    Some(egui::ColorImage::new([side, side], pixels))
}

fn phones(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.label(RichText::new(text("Paired phones")).strong());
    if app.ui.phones.phones.is_empty() {
        ui.label(text("None yet."));
        return;
    }
    let watching = app.phone.server.as_ref().map(|s| lock(&s.shared.watching).clone()).unwrap_or_default();
    let mut remove = None;
    for phone in &app.ui.phones.phones {
        ui.horizontal(|ui| {
            ui.label(if phone.name.is_empty() { "?" } else { &phone.name });
            let connected = watching.contains(&phone.token);
            if let Some(whose) = &phone.headphones {
                ui.label(crate::localized_format!("{name}'s headphones", name = whose));
            }
            ui.label(RichText::new(if connected { text("Phone connected") } else { text("Phone not connected") }).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = ui.button(text("Remove"));
                b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localized_format!("Remove {name}", name = phone.name)));
                if b.clicked() {
                    remove = Some(phone.token.clone());
                }
            });
        });
    }
    if let Some(token) = remove {
        super::forget(app, |p| p.token == token);
    }
}
