//! Narrow views of the live session; mix and clip edits use the native undoable commands.
mod muz;
mod studio;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod parity;

use crate::SoundApp;
use craft_wingman::{Host, Tool, Wingman};
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct Pane {
    chat: Wingman,
    open: bool,
    launcher: Option<egui::Id>,
}

impl Pane {
    pub(crate) fn document_replaced(&mut self) {
        self.chat.close();
        *self = Self::default();
    }
    pub(crate) fn hide_if_disabled(&mut self, enabled: bool) {
        if !enabled && self.open {
            self.chat.close();
            self.open = false;
        }
    }
}

impl SoundApp {
    /// Use the host's selected profile, including portable and nightly sessions.
    pub fn set_wingman_config_dir(&self, dir: std::path::PathBuf) {
        craft_wingman::set_config_dir(dir);
    }
}

pub(crate) fn ribbon(app: &mut SoundApp, ui: &mut egui::Ui, compact: bool) -> egui::Rect {
    let band = ui.available_rect_before_wrap();
    if !app.ui.show_wingman_pane || band.width() < 128.0 {
        return band;
    }
    let mut tile = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("wingman-ribbon")
            .max_rect(band.shrink2(egui::vec2(2., 1.)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let response = craft_wingman::commands::ribbon_tile(&mut tile, &mut app.wingman.open, crate::localization::text("Wingman"), compact);
    app.wingman.launcher = Some(response.id);
    if response.clicked() && !app.wingman.open {
        app.wingman.chat.close();
    }
    egui::Rect::from_min_max(band.min, egui::pos2(response.rect.left() - 6., band.bottom()))
}

pub(crate) fn show(app: &mut SoundApp, ui: &mut egui::Ui) {
    app.wingman.hide_if_disabled(app.ui.show_wingman_pane);
    if !app.wingman.open {
        return;
    }
    let mut chat = std::mem::take(&mut app.wingman.chat);
    let max = (ui.available_width() * 0.65).max(1.);
    let panel = egui::Panel::right("wingman")
        .resizable(true)
        .default_size(330.0_f32.min(max))
        .size_range(195.0_f32.min(max)..=max)
        .frame(egui::Frame::NONE.fill(ui.visuals().panel_fill).inner_margin(8))
        .show(ui, |ui| chat.show(ui, app));
    app.wingman.chat = chat;
    if panel.inner {
        app.wingman.open = false;
        if let Some(id) = app.wingman.launcher {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
}

const PAGE: usize = 40;

fn schema(fields: &[(&str, Value)], required: &[&str]) -> Value {
    let props: serde_json::Map<String, Value> = fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    json!({"type":"object","properties":props,"required":required,"additionalProperties":false})
}

fn integer() -> Value {
    json!({"type":"integer","minimum":0})
}
fn title() -> Value {
    json!({"type":"string","minLength":1,"maxLength":255})
}
fn id(v: &Value, key: &str) -> Result<u64, String> {
    v[key].as_u64().ok_or_else(|| format!("Expected a nonnegative integer for {key}"))
}
fn name_arg(v: &Value) -> Result<&str, String> {
    v["name"].as_str().filter(|s| !s.trim().is_empty() && s.chars().count() <= 255).ok_or_else(|| "Expected a name of 1–255 characters".into())
}
fn offset(v: &Value) -> Result<usize, String> {
    if v.get("offset").is_none() {
        return Ok(0);
    }
    usize::try_from(id(v, "offset")?).map_err(|_| "Offset out of range".into())
}
fn short(s: &str) -> String {
    s.chars().take(255).collect()
}

impl Host for SoundApp {
    fn app_name(&self) -> &'static str {
        "SoundCraft"
    }
    fn target(&self) -> String {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let edit = &self.engine.session().edit;
        let mut h = DefaultHasher::new();
        edit.selected_tracks.hash(&mut h);
        edit.selected_clips.hash(&mut h);
        format!("{:?}:{:?}", edit.edit_mode, edit.grid).hash(&mut h);
        format!("{}:{}:{}:{}:{}", self.doc_epoch, self.engine.revision, edit.selection.start, edit.selection.end, h.finish())
    }
    fn references(&self) -> &'static [&'static str] {
        &["session", "selection"]
    }
    fn reference(&self, name: &str) -> Option<Value> {
        let s = self.engine.session();
        match name {
            "session" => Some(
                json!({"name":short(&s.name),"playhead_sample":self.position(),"sample_rate_hz":s.sample_rate.hz(),"frame_rate":s.frame_rate.label(),"bit_depth":s.bit_depth,"tracks":s.tracks.len(),"markers":s.markers.len(),"dirty":self.engine.is_dirty()}),
            ),
            "selection" => Some(
                json!({"start_sample":s.edit.selection.start,"end_sample":s.edit.selection.end,"selected_clip_count":s.edit.selected_clips.len(),"selected_track_count":s.edit.selected_tracks.len(),
                "clips":s.edit.selected_clips.iter().take(PAGE).collect::<Vec<_>>(),"tracks":s.edit.selected_tracks.iter().take(PAGE).collect::<Vec<_>>()}),
            ),
            _ => None,
        }
    }
    fn tools(&self) -> Vec<Tool> {
        let mut tools = vec![
            Tool::new("session_info", "Read session format, sample rate and current edit range.", schema(&[], &[]), false).section("Session"),
            Tool::new("list_tracks", "List tracks and mixer state, in pages of 40.", schema(&[("offset", integer())], &[]), false).section("Mixer"),
            Tool::new(
                "list_clips",
                "List clips in the track's active playlist, in pages of 40. Positions are samples.",
                schema(&[("track", integer()), ("offset", integer())], &["track"]),
                false,
            )
            .section("Playlist"),
            Tool::new("list_markers", "Read memory locations, in pages of 40. Positions are samples.", schema(&[("offset", integer())], &[]), false)
                .section("Session"),
            Tool::new(
                "split_track",
                "Separate clips crossing an exact sample position on one track, without splitting its neighbors.",
                schema(&[("track", integer()), ("at_sample", integer())], &["track", "at_sample"]),
                true,
            )
            .section("Playlist"),
            Tool::new(
                "add_marker",
                "Add a named memory location at an absolute sample offset.",
                schema(&[("name", title()), ("at_sample", integer())], &["name", "at_sample"]),
                true,
            )
            .section("Session"),
            Tool::new(
                "set_track_pan",
                "Set one panner: -1 left, 0 center, 1 right. Channel index 0 is mono or left, 1 is stereo right.",
                schema(
                    &[
                        ("track", integer()),
                        ("pan", json!({"type":"number","minimum":-1,"maximum":1})),
                        ("channel", json!({"type":"integer","minimum":0,"maximum":1})),
                    ],
                    &["track", "pan", "channel"],
                ),
                true,
            )
            .section("Mixer"),
            Tool::new(
                "trim_clip",
                "Move one clip edge to an absolute sample offset in the current edit mode. Shuffle can move subsequent clips.",
                schema(
                    &[("clip", integer()), ("edge", json!({"type":"string","enum":["start","end"]})), ("at_sample", integer())],
                    &["clip", "edge", "at_sample"],
                ),
                true,
            )
            .section("Playlist"),
            Tool::new(
                "list_volume_envelope",
                "Read a track's volume automation breakpoints in pages of 40; times are samples, values are dB.",
                schema(&[("track", integer()), ("offset", integer())], &["track"]),
                false,
            )
            .section("Automation"),
            Tool::new(
                "set_volume_breakpoint",
                "Insert or replace the native volume automation breakpoint at this exact sample.",
                schema(
                    &[("track", integer()), ("at_sample", integer()), ("db", json!({"type":"number","minimum":-144,"maximum":12}))],
                    &["track", "at_sample", "db"],
                ),
                true,
            )
            .section("Automation"),
            Tool::new(
                "rename_track",
                "Rename one session track by ID.",
                schema(&[("track", integer()), ("name", title())], &["track", "name"]),
                true,
            )
            .section("Mixer"),
            Tool::new(
                "set_track_volume",
                "Set the track fader in dB; active native mix groups follow normally.",
                schema(&[("track", integer()), ("db", json!({"type":"number","minimum":-144,"maximum":12}))], &["track", "db"]),
                true,
            )
            .section("Mixer"),
            Tool::new(
                "rename_clip",
                "Rename one playlist clip without renaming its source file.",
                schema(&[("clip", integer()), ("name", title())], &["clip", "name"]),
                true,
            )
            .section("Playlist"),
            Tool::new(
                "set_clip_gain",
                "Set one playlist clip's gain in dB without changing the mixer fader.",
                schema(&[("clip", integer()), ("db", json!({"type":"number","minimum":-144,"maximum":36}))], &["clip", "db"]),
                true,
            )
            .section("Playlist"),
        ];
        tools.extend(studio::tools());
        tools.extend(muz::tools());
        tools
    }
    fn call(&mut self, name: &str, p: &Value) -> Result<Value, String> {
        if self.engine.transport.recording
            && !matches!(
                name,
                "find_sound_command"
                    | "muz_reference"
                    | "muz_check"
                    | "muz_read"
                    | "list_sound_plugins"
                    | "read_piano_roll"
                    | "read_sound_studio"
                    | "session_info"
                    | "list_tracks"
                    | "list_markers"
                    | "list_clips"
                    | "list_volume_envelope"
            )
        {
            return Err("Stop recording before editing the session".into());
        }
        if let Some(result) = muz::call(self, name, p) {
            return result;
        }
        if let Some(result) = studio::call(self, name, p) {
            return result;
        }
        let s = self.engine.session();
        let skip = offset(p)?;
        let db = |max: f64| p["db"].as_f64().filter(|v| (-144.0..=max).contains(v)).ok_or_else(|| format!("Expected dB from -144 to {max}"));
        let (cmd, args) = match name {
            "session_info" => return Ok(json!({"session":self.reference("session"),"selection":self.reference("selection")})),
            "list_tracks" => {
                return Ok(
                    json!({"total":s.tracks.len(),"tracks":s.tracks.iter().skip(skip).take(PAGE).map(|t|json!({"id":t.id,"name":short(&t.name),"kind":t.kind.id(),"format":t.format.label(),"volume_db":t.mixer.volume_db,"pan":t.mixer.pan,"mute":t.mixer.mute,"solo":t.mixer.solo,"clips":t.clips().len()})).collect::<Vec<_>>()}),
                );
            }
            "list_markers" => {
                return Ok(
                    json!({"total":s.markers.len(),"markers":s.markers.iter().skip(skip).take(PAGE).map(|m|json!({"id":m.id,"name":short(&m.name),"start":m.start,"end":m.end,"kind":m.kind})).collect::<Vec<_>>()}),
                );
            }
            "add_marker" => {
                let at =
                    p["at_sample"].as_i64().filter(|n| (0..=soundcraft_time::MAX_POSITION).contains(n)).ok_or("Sample outside the session bounds")?;
                ("markers.add", json!({"name":name_arg(p)?,"at":at,"kind":"marker"}))
            }
            "list_clips"
            | "rename_track"
            | "set_track_volume"
            | "split_track"
            | "set_track_pan"
            | "list_volume_envelope"
            | "set_volume_breakpoint" => {
                let track = id(p, "track")?;
                let t = s.tracks.iter().find(|t| t.id.0 == track).ok_or("Unknown track")?;
                match name {
                    "list_clips" => {
                        return Ok(
                            json!({"total":t.clips().len(),"clips":t.clips().iter().skip(skip).take(PAGE).map(|c|json!({"id":c.id,"name":short(&c.name),"start":c.start,"length":c.length,"gain_db":c.gain_db,"muted":c.muted,"locked":c.edit_locked||c.time_locked})).collect::<Vec<_>>()}),
                        );
                    }
                    "split_track" => {
                        let at = p["at_sample"].as_i64().filter(|x| *x >= 0).ok_or("Invalid sample offset")?;
                        if !t.clips().iter().any(|c| c.start < at && c.end() > at && !c.edit_locked && !c.time_locked) {
                            return Err("No unlocked clip crosses that sample".into());
                        }
                        ("edit.separate", json!({"tracks":[track],"at":at}))
                    }
                    "list_volume_envelope" => {
                        let lane = t.automation.iter().find(|l| l.param == soundcraft_model::AutoParam::Volume);
                        let points = lane.map_or(&[][..], |l| l.points.as_slice());
                        return Ok(
                            json!({"enabled":lane.is_some_and(|l|l.enabled),"total":points.len(),"points":points.iter().skip(skip).take(PAGE).map(|pt|json!({"at_sample":pt.at,"db":pt.value})).collect::<Vec<_>>()}),
                        );
                    }
                    "set_volume_breakpoint" => {
                        let at =
                            p["at_sample"].as_i64().filter(|i| (0..=soundcraft_time::MAX_POSITION).contains(i)).ok_or("Invalid sample offset")?;
                        ("automation.set_point", json!({"track":track,"param":"volume","at":at,"value":db(12.)?}))
                    }
                    "set_track_pan" => {
                        let pan = p["pan"].as_f64().filter(|v| (-1.0..=1.0).contains(v)).ok_or("Expected pan in -1 to 1")?;
                        let index = id(p, "channel")?;
                        if index > 1 {
                            return Err("Expected channel index 0 or 1".into());
                        }
                        ("mix.pan", json!({"track":track,"pan":pan,"index":index}))
                    }
                    "rename_track" => ("track.rename", json!({"track":track,"name":name_arg(p)?})),
                    _ => ("mix.volume", json!({"track":track,"db":db(12.)?})),
                }
            }
            "rename_clip" | "set_clip_gain" | "trim_clip" => {
                let clip = id(p, "clip")?;
                let c = s.tracks.iter().flat_map(|t| t.clips().iter()).find(|c| c.id.0 == clip).ok_or("Unknown clip in active playlists")?;
                if c.edit_locked {
                    return Err("Clip is edit-locked".into());
                }
                if name == "trim_clip" {
                    let edge = p["edge"].as_str().filter(|e| matches!(*e, "start" | "end")).ok_or("Specify start or end")?;
                    let at = p["at_sample"].as_i64().filter(|i| (0..=soundcraft_time::MAX_POSITION).contains(i)).ok_or("Invalid sample offset")?;
                    if c.time_locked || (edge == "start" && at >= c.end()) || (edge == "end" && at <= c.start) {
                        return Err("Locked or inverted clip bounds".into());
                    }
                    ("edit.trim_clip", json!({"clip":clip,(edge):at}))
                } else if name == "rename_clip" {
                    ("clip.rename", json!({"clip":clip,"name":name_arg(p)?}))
                } else {
                    ("clip.gain", json!({"clip":clip,"db":db(36.)?}))
                }
            }
            _ => return Err("Unknown SoundCraft tool".into()),
        };
        self.run(cmd, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_mixer_edit_roundtrips_through_native_undo() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let id = app.engine.session().tracks[0].id;
        let original = app.engine.session().tracks[0].name.clone();
        assert!(app.call("rename_track", &json!({"name":"Do not apply this to the selection"})).is_err());
        let previous = app.target();
        app.call("rename_track", &json!({"track":id,"name":"Wingman bridge fixture"})).unwrap();
        assert_eq!(app.engine.session().track(id).unwrap().name, "Wingman bridge fixture");
        assert_ne!(previous, app.target());
        assert!(app.engine.undo());
        assert_eq!(app.engine.session().track(id).unwrap().name, original);
        assert!(app.call("session.open", &json!({})).is_err());
    }
}
