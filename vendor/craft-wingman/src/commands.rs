//! Small, typed allowlists for hosts that already own a document command registry.
use crate::Tool;
use serde_json::{Value, json};

/// One explicitly admitted host command. The action's schema and invocation guard share a declaration.
pub struct Action {
    pub id: &'static str,
    section: &'static str,
    writes: bool,
    fields: &'static str,
}

impl Action {
    /// Fields are space-separated `name:type` declarations; `name?:type` is optional.
    pub const fn new(id: &'static str, section: &'static str, writes: bool, fields: &'static str) -> Self {
        Self { id, section, writes, fields }
    }

    pub const fn writes(&self) -> bool {
        self.writes
    }

    pub fn find<'a>(actions: &'a [Self], name: &str) -> Result<&'a Self, String> {
        let mut matches = actions.iter().filter(|a| a.id.replace('.', "_") == name);
        let action = matches.next().ok_or("Unknown tool")?;
        if matches.next().is_some() {
            return Err("Conflicting host tool name.".into());
        }
        Ok(action)
    }

    pub fn tool(&self, description: &str) -> Tool {
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        for definition in self.fields.split_whitespace() {
            let (field, kind) = definition.split_once(':').unwrap_or((definition, "string"));
            let name = field.trim_end_matches('?');
            let schema = match kind {
                "rect" => json!({"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4}),
                "series" => {
                    json!({"type":"array","maxItems":32,"items":{"type":"object","required":["name","values"],"additionalProperties":false,"properties":{"name":{"type":"string","maxLength":256},"values":{"type":"array","maxItems":256,"items":{"type":"number"}}}}})
                }
                "strings" => json!({"type":"array","items":{"type":"string","maxLength":1024},"maxItems":256}),
                "ids" => json!({"type":"array","items":{"type":"integer","minimum":0},"maxItems":256}),
                "index" => json!({"type":"integer","minimum":0}),
                "text" => json!({"type":"string","maxLength":65536}),
                "string" => json!({"type":"string","maxLength":1024}),
                "integer" | "number" | "boolean" | "object" => json!({"type":kind}),
                _ => Value::Bool(false),
            };
            properties.insert(name.to_owned(), schema);
            if !field.ends_with('?') {
                required.push(name);
            }
        }
        Tool::new(
            &self.id.replace('.', "_"),
            description,
            json!({
                "type":"object", "properties":properties, "required":required, "additionalProperties":false
            }),
            self.writes,
        )
        .section(self.section)
    }

    pub fn validate(&self, args: &Value) -> Result<(), String> {
        let values = args.as_object().ok_or("Expected named parameters")?;
        if values.keys().any(|k| !self.fields.split_whitespace().any(|f| f.split(':').next().unwrap_or("").trim_end_matches('?') == k)) {
            return Err("Unrecognized parameter".into());
        }
        for field in self.fields.split_whitespace() {
            let (key, kind) = field.split_once(':').unwrap_or((field, "string"));
            if !matches!(kind, "rect" | "series" | "strings" | "ids" | "index" | "integer" | "number" | "boolean" | "object" | "text" | "string") {
                return Err(format!("Unsupported field type for {key}"));
            }
            let Some(v) = values.get(key.trim_end_matches('?')) else {
                if key.ends_with('?') {
                    continue;
                }
                return Err(format!("Missing {key}"));
            };
            let valid = match kind {
                "rect" => v.as_array().is_some_and(|a| a.len() == 4 && a.iter().all(Value::is_number)),
                "series" => v.as_array().is_some_and(|a| {
                    a.len() <= 32
                        && a.iter().all(|s| {
                            s.as_object().is_some_and(|m| m.len() == 2)
                                && s["name"].as_str().is_some_and(|s| s.chars().count() <= 256)
                                && s["values"].as_array().is_some_and(|n| n.len() <= 256 && n.iter().all(Value::is_number))
                        })
                }),
                "strings" => v.as_array().is_some_and(|a| a.len() <= 256 && a.iter().all(|s| s.as_str().is_some_and(|s| s.chars().count() <= 1024))),
                "ids" => v.as_array().is_some_and(|a| a.len() <= 256 && a.iter().all(Value::is_u64)),
                "index" => v.as_u64().is_some_and(|n| u32::try_from(n).is_ok()),
                "integer" => v.is_i64(),
                "number" => v.is_number(),
                "boolean" => v.is_boolean(),
                "object" => v.is_object(),
                "text" => v.as_str().is_some_and(|s| s.chars().count() <= 65536),
                "string" => v.as_str().is_some_and(|s| s.chars().count() <= 1024),
                _ => false,
            };
            if !valid {
                return Err(format!("Invalid {key}"));
            }
        }
        Ok(())
    }
}

/// A compact, keyboard-accessible ribbon launcher using the suite artwork and the host's label.
pub fn launcher(ui: &mut egui::Ui, open: bool, label: &str) -> egui::Response {
    crate::install(ui.ctx());
    let image = egui::Image::new(crate::icon()).fit_to_exact_size(egui::vec2(21.0, 21.0));
    let button = ui.add(egui::Button::image(image).selected(open)).on_hover_text(label);
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), label));
    button
}

/// The ribbon's trailing command card. A single-row toolbar uses the same
/// horizontal icon/caption as GridCraft's compact ribbon.
pub fn ribbon_tile(ui: &mut egui::Ui, open: &mut bool, label: &str, compact: bool) -> egui::Response {
    use egui::{Align2, FontId, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
    let width = if compact { 88.0 } else { 74.0 };
    let height = if compact { 28.0 } else { ui.available_height().clamp(60.0, 90.0) };
    let (tile, mut response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if response.clicked() {
        *open = !*open;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, response.enabled(), *open, label));
    if ui.is_rect_visible(tile) {
        let style = ui.visuals();
        let radius = if compact { 6.0 } else { 10.0 };
        let fill = if response.hovered() {
            style.widgets.hovered.bg_fill
        } else if *open {
            style.selection.bg_fill
        } else {
            style.panel_fill
        };
        let outline = if response.has_focus() || *open { style.selection.stroke.color } else { style.widgets.noninteractive.bg_stroke.color };
        ui.painter().rect_filled(tile, radius, fill);
        ui.painter().rect_stroke(tile, radius, Stroke::new(if response.has_focus() { 2.0 } else { 1.0 }, outline), StrokeKind::Inside);
        let (side, center, caption, anchor) = if compact {
            (20.0, pos2(tile.left() + 14.0, tile.center().y), pos2(tile.left() + 28.0, tile.center().y), Align2::LEFT_CENTER)
        } else {
            (32.0, tile.center() - vec2(0.0, 10.0), tile.center() + vec2(0.0, 19.0), Align2::CENTER_CENTER)
        };
        // Keep the embedded texture alive independently of host image-loader registration.
        let id = egui::Id::unique("craft.wingman.ribbon_icon");
        let cached = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id));
        let texture = cached.or_else(|| {
            let pixels = image::load_from_memory_with_format(include_bytes!("../artcraft-ai-256.png"), image::ImageFormat::Png).ok()?.into_rgba8();
            let image = egui::ColorImage::from_rgba_unmultiplied([pixels.width() as usize, pixels.height() as usize], &pixels);
            let t = ui.ctx().load_texture("craft-wingman", image, egui::TextureOptions::LINEAR);
            ui.ctx().data_mut(|d| d.insert_temp(id, t.clone()));
            Some(t)
        });
        if let Some(t) = texture {
            ui.painter().image(
                t.id(),
                Rect::from_center_size(center, vec2(side, side)),
                Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                egui::Color32::WHITE,
            );
        }
        ui.painter().text(caption, anchor, label, FontId::proportional(13.0), style.text_color());
    }
    response.on_hover_text(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_aliases_and_unknown_field_types_fail_closed() {
        let actions = [Action::new("a.b", "A", true, ""), Action::new("a_b", "B", false, "")];
        assert!(Action::find(&actions, "a_b").is_err());
        let bad = Action::new("a.b", "A", true, "typo?:booolean");
        assert!(bad.validate(&json!({})).is_err());
        assert!(bad.validate(&json!({"typo":"yes"})).is_err());
    }
}
