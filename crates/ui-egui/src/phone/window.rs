//! Setup › Phone Mixer: the switch, the code to scan, and the phones that were paired.

use super::server::{self, lock};
use crate::SoundApp;
use crate::localization::text;
use egui::RichText;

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
        connect(app, ui);
    }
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
