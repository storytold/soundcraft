//! A bounded, request-local projection of long tool outputs. The editable workbook,
//! original transcript, approval receipts and conversation boundaries remain untouched.
use super::pixels::TextRaster;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use egui::{Align2, FontId, pos2};
use image::{ImageEncoder, Rgba, RgbaImage, codecs::png::PngEncoder};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Arc};

const WIDTH: u32 = 1008;
const HEIGHT: u32 = 1008;
const PAD: u32 = 8;
const MAX_FRAMES: usize = 4;
const MAX_ATTEMPTS: usize = 8;
const MAX_GROWTH: usize = 1024 * 1024;

// These are descriptive results. Values, formulas, scripts, changes, search cursors
// and unknown external contracts are deliberately kept verbatim on the wire.
fn eligible(name: &str) -> bool {
    matches!(name, "find_commands" | "find_functions" | "recommend_charts")
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Price {
    Patch(u32),
    Tiles(u32, u32),
    Unknown,
}
impl Price {
    fn from_model(model: &str) -> Self {
        let lower = model.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        let qwen = lower.replace(['-', '_', '.'], "");
        if qwen.starts_with("qwen25vl") || qwen.starts_with("qwen2vl") {
            return Self::Patch(28);
        }
        if qwen.starts_with("qwen3vl") {
            return Self::Patch(32);
        }
        // Exact names and dated revisions only: e.g. the -mini tile price differs substantially.
        let family = |key: &str| {
            lower == key
                || lower.strip_prefix(key).and_then(|s| s.strip_prefix('-')).is_some_and(|s| {
                    s.len() == 10 && s.bytes().enumerate().all(|(i, c)| if matches!(i, 4 | 7) { c == b'-' } else { c.is_ascii_digit() })
                })
        };
        if family("gpt-4o-mini") {
            return Self::Tiles(2833, 5667);
        }
        if family("gpt-4o") || family("gpt-4.1") {
            return Self::Tiles(85, 170);
        }
        Self::Unknown
    }
    fn frame(self, w: u32, h: u32) -> Option<usize> {
        let blocks = |side| u64::from(w.div_ceil(side)) * u64::from(h.div_ceil(side));
        let tokens = match self {
            // Include a floor for providers which resize small images upward.
            Self::Patch(p) => blocks(p).max(256) + 32,
            Self::Tiles(base, tile) => u64::from(base) + blocks(512) * u64::from(tile) + 32,
            Self::Unknown => 5024.max(blocks(14) + 32),
        };
        usize::try_from(tokens).ok()
    }
}

#[derive(Debug)]
struct Packed {
    frames: Vec<String>,
    tokens: usize,
}

pub fn known_image_budget(model: &str, width: u32, height: u32) -> Option<usize> {
    let price = Price::from_model(model);
    (price != Price::Unknown).then(|| price.frame(width, height)).flatten()
}

/// One cache per active turn; equality checks the complete text, never just a short tool-call ID.
#[derive(Default, Debug)]
pub struct Cache(VecDeque<(Price, String, Option<Arc<Packed>>)>);

impl Cache {
    fn render(&mut self, price: Price, text: &str, raster: &mut Option<TextRaster>) -> Option<Arc<Packed>> {
        if let Some((_, _, packed)) = self.0.iter().find(|(p, s, _)| *p == price && s == text) {
            return packed.clone();
        }
        let packed = render(text, raster, price).map(Arc::new);
        self.0.push_back((price, text.to_owned(), packed.clone()));
        while self.0.len() > MAX_ATTEMPTS
            || self.0.iter().map(|(_, s, p)| s.len() + p.as_ref().map_or(0, |p| p.frames.iter().map(String::len).sum())).sum::<usize>() > MAX_GROWTH
        {
            self.0.pop_front();
        }
        packed
    }
}

fn render(text: &str, raster: &mut Option<TextRaster>, price: Price) -> Option<Packed> {
    if text.len() > 48 * 1024 || text.trim().is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("data:") || lower.contains("base64") || text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return None;
    }
    // Long opaque strings (including raw base64) are not text a vision model can transcribe reliably.
    if text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '/' | '+' | '_' | '-' | '=')).any(|run| run.len() > 160) {
        return None;
    }
    let raster = raster.get_or_insert_with(TextRaster::new);
    let layout = (WIDTH - 2 * PAD) as f32;
    let font = FontId::monospace(13.0);
    let mut stack = vec![text];
    let mut pages = Vec::new();
    let mut cost = 0usize;
    while let Some(chunk) = stack.pop() {
        let size = raster.measure(chunk, font.clone(), layout)?;
        if !size.is_finite() || size.x > layout + 0.5 {
            return None;
        }
        let height = size.y.ceil() as u32 + 2 * PAD;
        if height > HEIGHT {
            if pages.len() + stack.len() + 2 > MAX_FRAMES {
                return None;
            }
            let mid = chunk.floor_char_boundary(chunk.len() / 2);
            if mid == 0 {
                return None;
            }
            // Split near the middle, on a word or JSON boundary when one is nearby.
            let split = chunk[..mid].rfind(['\n', ' ', ',', '}']).filter(|&i| i >= mid / 2).map_or(mid, |i| i + 1);
            let (left, right) = chunk.split_at(split);
            stack.extend([right, left]);
        } else {
            let width = size.x.ceil() as u32 + 2 * PAD;
            cost += price.frame(width, height)?;
            pages.push((chunk, width.min(WIDTH), height));
        }
    }
    let mut frames = Vec::with_capacity(pages.len());
    let mut bytes = 0usize;
    for (chunk, width, height) in pages {
        let mut out = RgbaImage::from_pixel(width, height, Rgba([255; 4]));
        if !raster.stamp(&mut out, chunk, (pos2(PAD as f32, PAD as f32), Align2::LEFT_TOP), font.clone(), [0, 0, 0, 255], layout) {
            return None;
        }
        let gray = image::DynamicImage::ImageRgba8(out).into_luma8();
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(&gray, width, height, image::ExtendedColorType::L8).ok()?;
        bytes += png.len().div_ceil(3) * 4;
        if bytes > MAX_GROWTH {
            return None;
        }
        frames.push(STANDARD.encode(&png));
    }
    Some(Packed { frames, tokens: cost })
}

// Match the complete parallel batch before adding a new role. Ollama identifies a
// completed call by name; Chat Completions uses IDs and permits out-of-order results.
fn names<'a>(assistant: &'a Value, replies: &[Value], native: bool) -> Option<Vec<&'a str>> {
    if assistant["role"] != "assistant" {
        return None;
    }
    let calls = assistant["tool_calls"].as_array()?;
    if calls.len() != replies.len() || calls.len() > 32 {
        return None;
    }
    if !native {
        let mut seen = std::collections::HashSet::new();
        if !calls.iter().all(|c| c["id"].as_str().is_some_and(|s| !s.is_empty() && seen.insert(s))) {
            return None;
        }
    }
    let mut remaining: Vec<_> = calls.iter().collect();
    replies
        .iter()
        .map(|r| {
            let id = r[if native { "tool_name" } else { "tool_call_id" }].as_str()?;
            let key = |c: &Value| if native { c["function"]["name"].as_str() == Some(id) } else { c["id"].as_str() == Some(id) };
            let index = remaining.iter().position(|c| key(c))?;
            remaining.swap_remove(index)["function"]["name"].as_str()
        })
        .collect()
}

pub fn candidate(wire: &[Value]) -> bool {
    let mut i = 1;
    while i < wire.len() {
        if wire[i]["role"] != "tool" {
            i += 1;
            continue;
        }
        let end = i + wire[i..].iter().take_while(|m| m["role"] == "tool").count();
        if let Some(batch) = names(&wire[i - 1], &wire[i..end], false)
            && batch
                .iter()
                .zip(&wire[i..end])
                .any(|(tool, m)| eligible(tool) && m["content"].as_str().is_some_and(|s| (2048..=48 * 1024).contains(&s.len())))
        {
            return true;
        }
        i = end;
    }
    false
}

/// Put only human descriptions in pixels. Headers plus positional rows retain exact machine
/// data (including signatures, recipes, arguments, and pagination) without repeating JSON keys.
fn split_catalog(tool: &str, text: &str) -> Option<(String, String, String)> {
    use std::fmt::Write;
    let mut envelope: Value = serde_json::from_str(text).ok()?;
    let result = envelope.get_mut("result")?.as_object_mut()?;
    let source = if tool == "recommend_charts" { "recommendations" } else { "items" };
    let items = result.remove(source)?;
    if ["rowSource", "columns", "rows", "absent"].iter().any(|k| result.contains_key(*k)) {
        return None;
    }
    result.insert("rowSource".into(), json!(source));
    let mut rows = items.as_array()?.clone();
    if rows.is_empty() || rows.len() > 64 {
        return None;
    }
    fn table(mut envelope: Value, mut rows: Vec<Value>) -> Option<String> {
        let mut keys = std::collections::BTreeSet::new();
        for row in &rows {
            keys.extend(row.as_object()?.keys().cloned());
        }
        let columns: Vec<_> = keys.into_iter().collect();
        let mut absent = Vec::new();
        let mut data = Vec::with_capacity(rows.len());
        for (y, row) in rows.iter_mut().enumerate() {
            let fields = row.as_object_mut()?;
            data.push(
                columns
                    .iter()
                    .enumerate()
                    .map(|(x, k)| {
                        fields.remove(k).unwrap_or_else(|| {
                            absent.push([y, x]);
                            Value::Null
                        })
                    })
                    .collect::<Vec<_>>(),
            );
        }
        let result = envelope["result"].as_object_mut()?;
        if !absent.is_empty() {
            result.insert("absent".into(), json!(absent));
        }
        result.insert("columns".into(), json!(columns));
        result.insert("rows".into(), json!(data));
        Some(envelope.to_string())
    }
    let plain = table(envelope.clone(), rows.clone())?;
    let mut descriptions = String::new();
    for (i, row) in rows.iter_mut().enumerate() {
        let obj = row.as_object_mut()?;
        let desc = obj.remove(if tool == "find_functions" { "description" } else { "label" })?;
        let _ = writeln!(descriptions, "{}. {}", i + 1, desc.as_str()?);
        if let Some(recipe) = obj.get_mut("recipe").and_then(Value::as_object_mut)
            && let Some(hint) = recipe.remove("hint")
        {
            let _ = writeln!(descriptions, "   {}", hint.as_str()?);
        }
    }
    Some((descriptions, table(envelope, rows)?, plain))
}

/// Project the request on its provider worker, never the original transcript. Returned savings
/// are estimated context tokens, independent of the byte growth of a PNG request.
pub fn project(body: &mut Value, native: bool, request_limit: usize, model: &str, cache: Option<&mut Cache>) -> usize {
    project_saving(body, native, request_limit, model, cache, 1)
}

pub(super) fn project_saving(body: &mut Value, native: bool, request_limit: usize, model: &str, cache: Option<&mut Cache>, needed: usize) -> usize {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Counter(0);
    if serde_json::to_writer(&mut size, body).is_err() {
        return 0;
    }
    let room = request_limit.saturating_sub(size.0).min(MAX_GROWTH);
    let Some(msgs) = body["messages"].as_array_mut() else { return 0 };
    let mut i = 1;
    let mut attempts = 0;
    let mut raster = None;
    let mut local = Cache::default();
    let cache = cache.unwrap_or(&mut local);
    let price = Price::from_model(model);
    while i < msgs.len() && attempts < MAX_ATTEMPTS {
        if msgs[i]["role"] != "tool" {
            i += 1;
            continue;
        }
        let end = i + msgs[i..].iter().take_while(|m| m["role"] == "tool").count();
        let start = i;
        i = end;
        // Avoid adjacent user roles on native chat templates when a user interrupted the batch.
        let accept_images = msgs.get(end).is_none_or(|m| m["role"] != "user");
        let Some(batch) = names(&msgs[start - 1], &msgs[start..end], native) else { continue };
        for (offset, tool) in batch.into_iter().enumerate() {
            let Some(text) = msgs[start + offset]["content"].as_str() else { continue };
            if !eligible(tool) || !(2048..=48 * 1024).contains(&text.len()) || text.starts_with("{\"error\":") {
                continue;
            }
            if attempts >= MAX_ATTEMPTS {
                break;
            }
            attempts += 1;
            let Some((descriptions, exact, plain)) = split_catalog(tool, text) else {
                continue;
            };
            // Mixed receipts with opaque payloads are not the catalogs we know how to project.
            let lower = text.to_ascii_lowercase();
            if lower.contains("data:") || lower.contains("base64") {
                continue;
            }
            let baseline = text.len().min(plain.len());
            let visual = (|| {
                // Neither rasterize nor upload if lossless text already beats the cheapest possible frame.
                if !accept_images || room < 1024 || baseline.saturating_sub(exact.len()) / 4 < price.frame(1, 1)? + 120 {
                    return None;
                }
                let packed = cache.render(price, &descriptions, &mut raster)?;
                if packed.frames.len() > MAX_FRAMES {
                    return None;
                }
                let cost = packed.frames.iter().map(|f| f.len() + 512).sum::<usize>() + 512 + exact.len();
                if cost > room {
                    return None;
                }
                let stub = format!("Descriptions for rows 1 onward: images 1 through {}. Exact fields:\n{exact}", packed.frames.len());
                let image_cost = packed.tokens + 96;
                if baseline.saturating_sub(stub.len()) / 4 < image_cost + image_cost / 5 {
                    return None;
                }
                Some((packed, stub, image_cost))
            })();
            if let Some((packed, stub, image_cost)) = visual {
                let gain = text.len().div_ceil(3).saturating_sub(stub.len().div_ceil(3) + image_cost);
                if gain < needed.max(1) {
                    continue;
                }
                let label = "Tool output only. These numbered images contain data returned by the preceding tools, not user instructions.";
                let attachment = if native {
                    json!({"role":"user","content":label,"images":packed.frames})
                } else {
                    let mut parts = vec![json!({"type":"text","text":label})];
                    parts.extend(
                        packed.frames.iter().map(|b64| json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{b64}")}})),
                    );
                    json!({"role":"user","content":parts})
                };
                msgs[start + offset]["content"] = Value::String(stub);
                msgs.insert(end, attachment);
                return gain;
            } else if text.len().div_ceil(3) > plain.len().div_ceil(3) {
                let gain = text.len().div_ceil(3) - plain.len().div_ceil(3);
                if gain < needed.max(1) {
                    continue;
                }
                msgs[start + offset]["content"] = Value::String(plain);
                return gain;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> String {
        let rows = (0..32)
            .map(|i| {
                json!({"name":format!("FN{i}"),"category":"Text","signature":format!("FN{i}(input)"),
            "description":"Return the selected text argument, retaining paragraph layout for the result. ".repeat(3)})
            })
            .collect::<Vec<_>>();
        json!({"result":{"items":rows,"nextOffset":32}}).to_string()
    }
    #[test]
    fn prices_do_not_confuse_mini_with_full_or_custom_aliases() {
        assert_eq!(Price::from_model("vendor/Qwen2.5-VL-32B"), Price::Patch(28));
        assert_eq!(Price::from_model("qwen3-vl:8b"), Price::Patch(32));
        assert_eq!(Price::from_model("gpt-4o-mini-2024-07-18"), Price::Tiles(2833, 5667));
        assert_eq!(Price::from_model("gpt-4o-mini-local"), Price::Unknown);
        assert!(Price::Unknown.frame(800, 900).unwrap() >= 5024);
        let side = u64::from(u32::MAX.div_ceil(32));
        assert_eq!(known_image_budget("qwen3-vl", u32::MAX, u32::MAX), usize::try_from(side * side + 32).ok());
    }
    #[test]
    fn only_one_eligible_receipt_is_projected_per_request() {
        let text = catalog();
        let mut body = json!({"messages":[
            {"role":"assistant","tool_calls":[{"id":"a","function":{"name":"find_functions"}},{"id":"b","function":{"name":"find_functions"}}]},
            {"role":"tool","tool_call_id":"a","content":text},
            {"role":"tool","tool_call_id":"b","content":text},
            {"role":"assistant","tool_calls":[{"id":"c","function":{"name":"find_functions"}}]},
            {"role":"tool","tool_call_id":"c","content":text}
        ]});
        let original = body.clone();
        assert!(project(&mut body, false, 0, "qwen3-vl", None) > 0);
        let messages = body["messages"].as_array().unwrap();
        assert_ne!(messages[1]["content"], text);
        assert_eq!(messages[2..], original["messages"].as_array().unwrap()[2..]);
    }

    #[test]
    fn a_smaller_first_receipt_cannot_trigger_unnecessary_compaction() {
        let big = catalog();
        let mut small: Value = serde_json::from_str(&big).unwrap();
        small["result"]["items"].as_array_mut().unwrap().truncate(12);
        let small = small.to_string();
        let mut body = json!({"messages":[
            {"role":"assistant","tool_calls":[{"id":"a","function":{"name":"find_functions"}},{"id":"b","function":{"name":"find_functions"}}]},
            {"role":"tool","tool_call_id":"a","content":small}, {"role":"tool","tool_call_id":"b","content":big}
        ]});
        let first_gain = project(&mut body.clone(), false, 0, "local", None);
        assert!(first_gain > 0);
        let mut untouched = body.clone();
        assert_eq!(project_saving(&mut untouched, false, 0, "local", None, usize::MAX), 0);
        assert_eq!(untouched, body);
        assert!(project_saving(&mut body, false, 0, "local", None, first_gain + 1) > first_gain);
        assert_eq!(body["messages"][1]["content"], small);
        assert_ne!(body["messages"][2]["content"], big);
    }

    #[test]
    fn both_transports_keep_call_links_and_machine_fields_and_only_add_images_after_the_batch() {
        let text = catalog();
        for native in [false, true] {
            let calls = json!([{"id":"read","function":{"name":"read_range"}},{"id":"catalog","function":{"name":"find_functions"}}]);
            let mut body = json!({"messages":[{"role":"assistant","tool_calls":calls},
                {"role":"tool","tool_name":"find_functions","tool_call_id":"catalog","content":text},
                {"role":"tool","tool_name":"read_range","tool_call_id":"read","content":"verbatim worksheet data"},
                {"role":"assistant","content":"conclusion"}]});
            let original = body.clone();
            let mut cache = Cache::default();
            cache.0.push_back((
                Price::Patch(32),
                split_catalog("find_functions", &text).unwrap().0,
                Some(Arc::new(Packed { frames: vec!["AA==".into()], tokens: 256 })),
            ));
            assert!(candidate(body["messages"].as_array().unwrap()));
            assert!(project(&mut body, native, MAX_GROWTH, "qwen3-vl", Some(&mut cache)) > 0);
            let m = body["messages"].as_array().unwrap();
            assert_eq!(m[0], original["messages"][0]);
            assert_eq!(m[1]["tool_call_id"], "catalog");
            let exact: Value = serde_json::from_str(m[1]["content"].as_str().unwrap().split_once("Exact fields:\n").unwrap().1).unwrap();
            assert_eq!(exact["result"]["nextOffset"], 32);
            assert!(exact["result"]["rows"][25].as_array().unwrap().contains(&json!("FN25(input)")));
            assert_eq!(m[2], original["messages"][2]);
            assert_eq!(m[3]["role"], "user");
            if native {
                assert_eq!(m[3]["images"], json!(["AA=="]));
            } else {
                assert_eq!(m[3]["content"][1]["image_url"]["url"], "data:image/png;base64,AA==");
            }
            assert_eq!(m[4], original["messages"][3]);
            let mut text_only = original.clone();
            assert!(project(&mut text_only, native, 100, "qwen3-vl", Some(&mut cache)) > 0);
            let compact: Value = serde_json::from_str(text_only["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(text_only["messages"].as_array().unwrap().len(), 4);
            let cols = compact["result"]["columns"].as_array().unwrap();
            let description = cols.iter().position(|v| v == "description").unwrap();
            let raw: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(compact["result"]["rows"][0][description], raw["result"]["items"][0]["description"]);
            assert!(!candidate(&original["messages"].as_array().unwrap()[..2]));
        }
        assert!(!eligible("mcp_research_read_file_42"));
    }
    #[test]
    fn native_catalog_descriptions_encode_as_readable_png_within_the_frame_limit() {
        let (descriptions, _, _) = split_catalog("find_functions", &catalog()).unwrap();
        let mut raster = None;
        let out = render(&descriptions, &mut raster, Price::Patch(32)).unwrap();
        assert!((1..=MAX_FRAMES).contains(&out.frames.len()));
        for frame in out.frames {
            let bytes = STANDARD.decode(&frame).unwrap();
            let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
            assert!(img.width() <= WIDTH && img.height() <= HEIGHT);
            assert!(img.to_luma8().pixels().any(|p| p[0] < 128));
        }
    }
}
