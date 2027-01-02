//! Model Context Protocol server (stdio, newline-delimited JSON-RPC 2.0), backed by
//! `craft_mcp_server`.

use crate::Backend;
use craft_mcp_server::{Contents, Effect, Info, Options, Tools};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

pub use craft_mcp_server::PROTOCOL_VERSION;
const MAX_BATCH_CALLS: usize = 1000;
/// The tool that says which folders this session may open and save files in (the shared name and
/// description of every Craft app's MCP server).
#[cfg(not(target_arch = "wasm32"))]
const AGENT_FOLDERS_TOOL: &str = craft_control::agents::FOLDERS_TOOL;
#[cfg(not(target_arch = "wasm32"))]
const AGENT_FOLDERS_DESCRIPTION: &str = craft_control::agents::FOLDERS_TOOL_DESCRIPTION;
#[cfg(target_arch = "wasm32")]
const AGENT_FOLDERS_TOOL: &str = "agent_folders";
#[cfg(target_arch = "wasm32")]
const AGENT_FOLDERS_DESCRIPTION: &str = "The folders this session may open and save files in.";
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

const INSTRUCTIONS: &str = "SoundCraft is a digital audio workstation (Pro Tools-class). Everything a user can do is a \
command: call `list_commands` to discover ids and their params, then `execute` (or `batch`). Positions are samples \
(integers), `{\"seconds\": x}`, or time strings like \"bars_beats:5|1|000\" / \"0:12.500\". MIDI ticks are 960 per quarter \
note (3840 per 4/4 bar). Tracks are referenced by id \
or name. Verify your work with `inspect_session` (tracks, clips, mixer, automation, markers, key signatures, selection). Programmatic \
calls never open dialogs. Tools marked APP_ONLY need the open SoundCraft window (plain `soundcraft-cli mcp` while SoundCraft lets agents in: without the suite's AI-MCP flag, Let AI agents use this window and Allow Agent Control on Settings › AI Agents; with it, the ArtCraft Launcher's Settings › AI agents switch). `agent_folders` says where files may be opened and saved.";

struct SoundcraftTools<B: Backend> {
    backend: B,
}

pub struct Server<B: Backend> {
    inner: craft_mcp_server::Server<SoundcraftTools<B>>,
}

fn tool(name: &str, title: &str, desc: &str, props: Value, required: &[&str], effect: Effect) -> Value {
    craft_mcp_server::tool(name, title, desc, json!({"type": "object", "properties": props, "required": required}), effect)
}

/// `file.bounce_mix` takes its bit depth as a number (16, 24, 32) or a string ("16", "24", "32",
/// "32f"). The `enum` sits next to the `anyOf`, as in `new_session`, because
/// `craft_mcp_server::check_arguments` checks only the types inside an `anyOf` branch.
fn bit_depth_schema() -> Value {
    json!({
        "anyOf": [{"type": "integer"}, {"type": "string"}],
        "enum": [16, 24, 32, "16", "24", "32", "32f"],
        "description": "16, 24 (default) or 32 (32-bit float, also \"32f\")",
    })
}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        tool(
            "list_commands",
            "List Commands",
            "List SoundCraft commands (id, label, menu path, shortcut, params doc, enabled).",
            json!({"filter": {"type": "string", "description": "substring of id or label"}}),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "execute",
            "Run Command",
            "Run one command by id with JSON params. Returns the command's result.",
            json!({"command": {"type": "string"}, "params": {"type": "object"}}),
            &["command"],
            Effect::Files,
        ),
        tool(
            "batch",
            "Run Commands",
            "Run up to 1000 commands in order; stops at the first error unless keep_going. Larger batches are rejected before any command runs.",
            json!({"calls": {"type": "array", "maxItems": MAX_BATCH_CALLS, "items": {"type": "object", "properties": {"command": {"type": "string"}, "params": {"type": "object"}}}}, "keep_going": {"type": "boolean"}}),
            &["calls"],
            Effect::Files,
        ),
        tool(
            "inspect_session",
            "Inspect Session",
            "The whole session as JSON: tracks (clips, inserts, sends, automation), busses, markers, groups, selection, transport. Both summary and full include key_signatures, a list of {at, key} entries ordered by sample position.",
            json!({"detail": {"type": "string", "enum": ["summary", "full"]}}),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "new_session",
            "New Session",
            "Start a new session: blank, the built-in demo, or from a saved template.",
            json!({
                "name": {"type": "string"},
                "sample_rate": {
                    "type": ["integer", "null"],
                    "description": "Sample rate in Hz. A saved template keeps its own rate: leave it out or pass null.",
                },
                "template": {
                    "type": "string",
                    "description": "\"blank\" (default), \"demo\" for the built-in demo, or the path of a saved template (.scraft).",
                },
                "bit_depth": {
                    "anyOf": [{"type": "integer"}, {"type": "string"}],
                    "enum": [16, 24, 32, "16", "24", "32", "32f"],
                    "description": "Session bit depth: 16, 24, or 32 (float, also \"32f\"). Left out, a blank or demo session is 24-bit and a saved template keeps its own depth.",
                },
                "replace": {
                    "type": "boolean",
                    "description": "true to discard unsaved changes in the open session. Without it, a session with unsaved changes is kept and the call is refused.",
                },
            }),
            &[],
            // A saved template is a session file read from disk, as `open_session` reads one.
            Effect::Files,
        ),
        tool(
            "open_session",
            "Open Session",
            "Open a .scraft session file (replace: true to discard unsaved changes in the open session).",
            json!({"path": {"type": "string"}, "replace": {"type": "boolean"}}),
            &["path"],
            Effect::Files,
        ),
        tool(
            "save_session",
            "Save Session",
            "Save the session (path required the first time; replace: true to save over another existing file, or over this one when it was changed outside this session).",
            json!({"path": {"type": "string"}, "replace": {"type": "boolean"}}),
            &[],
            Effect::Files,
        ),
        tool(
            "import_audio",
            "Import Audio",
            "Import audio (WAV, AIFF, FLAC, MP3, OGG, AAC/M4A, ALAC, CAF). Supply either path or paths. Several files require new tracks, one per file. link: true plays the files from where they are instead of copying them; media_folder: the path of a Media Folder to copy them into instead of the session.",
            json!({
                "path": {"type": ["string", "null"]},
                "paths": {"type": ["array", "null"], "items": {"type": "string"}},
                "track": {"type": ["string", "integer"]},
                "at": {},
                "new_tracks": {"type": ["boolean", "null"], "description": "Create new tracks by default; false uses the selected audio track unless track is supplied. An existing track accepts one file."},
                "link": {"type": "boolean"},
                "media_folder": {"type": "string"},
            }),
            &[],
            Effect::Files,
        ),
        tool(
            "bounce_mix",
            "Bounce Mix",
            "Render the mix to an audio file. Returns peak dBFS and integrated LUFS. Optionally normalizes to a peak (normalize) or to a loudness with a true-peak ceiling (target_lufs, true_peak_ceiling_db).",
            json!({
                "path": {"type": "string"},
                "format": {"type": "string", "enum": craft_audio::ENCODE_EXTENSIONS},
                "bit_depth": bit_depth_schema(),
                "start": {},
                "end": {},
                "normalize": {"type": "boolean", "description": "Peak-normalize to -0.1 dBFS. Cannot be combined with target_lufs."},
                "target_lufs": {"type": "number", "minimum": -70, "maximum": 0, "description": "Normalize the integrated loudness to this many LUFS. The result adds gain_db, and a warning when the true-peak ceiling kept it short of the target or the loudness could not be measured."},
                "true_peak_ceiling_db": {"type": "number", "minimum": -30, "maximum": 0, "description": "True-peak ceiling in dBTP (default -1). Requires target_lufs. The gain is lowered to hold it; no limiter is used."},
                "sample_rate": {"type": "integer", "minimum": 8000, "maximum": 768000, "description": "Delivery rate in Hz; defaults to the session rate."},
                "source": {"type": "string", "description": "Omit for the main mix. The reserved \"main\" alias is case-insensitive and selects the main mix even if a bus has that name. Any other name must match a bus."},
                "dither": {"type": "boolean", "description": "Apply dither to integer output (default: true)."},
                "replace": {"type": "boolean", "description": "Explicitly replace an existing mix file (default: false)."},
                "fold_down": {"type": "string", "description": "Use stereo for a stereo fold-down or none to keep the source layout."},
            }),
            &["path"],
            Effect::Files,
        ),
        tool("parity", "Parity Report", "Feature-parity report against the incumbent's menu catalog.", json!({}), &[], Effect::ReadOnly),
        tool(AGENT_FOLDERS_TOOL, "Agent Folders", AGENT_FOLDERS_DESCRIPTION, json!({}), &[], Effect::ReadOnly),
        tool("screenshot", "Screenshot", "APP_ONLY. Screenshot the app window (PNG).", json!({"path": {"type": "string"}}), &[], Effect::Files),
        tool(
            "ui_inspect",
            "Inspect UI",
            "APP_ONLY. UI state: front window, panels, layout rectangles of tracks, dialogs.",
            json!({}),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "ui_set",
            "Set UI State",
            "APP_ONLY. Set UI state fields, e.g. {\"window\": \"Mix\"}.",
            json!({"state": {"type": "object"}}),
            &["state"],
            // `undo_levels` can drop undo history for good.
            Effect::Replaces,
        ),
        tool(
            "menu_invoke",
            "Invoke Menu Item",
            "APP_ONLY. Invoke a menu item like a click (may open its dialog), e.g. \"Track > New...\".",
            json!({"path": {"type": "string"}}),
            &["path"],
            Effect::Files,
        ),
        tool(
            "tour_targets",
            "List What a Tour Can Point At",
            "APP_ONLY. What is on screen now that has a name: name, role and rectangle. The names are in the window's language. Filter by a part of the name. menu_invoke opens the window or dialog of a menu item, so what is in it can be pointed at; a menu itself can't be opened that way: give its path in the text.",
            json!({"filter": {"type": "string"}}),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "tour_show",
            "Show a Tour Step",
            "APP_ONLY. Show the person around: dims the window but for one element and explains it on a card beside it, with Next, Previous (from the second of numbered steps on), Stop and a field for a question. The window stays usable: they can click anything and the step stays. If they haven't said how they work, ask in your conversation first, and show only what matters to them, in 5 to 8 steps, in their language. Look up what you tell them (list_commands, tour_targets), and say so when something they need isn't there. `target` is a name from tour_targets, or a part of one; `near` the same for something close by when several fit. `action` is something to try. It returns at once; then call tour_state with `wait`. To answer a question, show the step again with the answer as `text`. clear: true ends the tour.",
            json!({
                "target": {"type": "string"},
                "role": {"type": "string", "description": "Only an element with this role, as tour_targets gives it."},
                "near": {"type": "string"},
                "title": {"type": "string"},
                "text": {"type": "string", "description": "At most 600 characters; two or three short sentences read best."},
                "action": {"type": "string"},
                "step": {"type": "integer", "description": "The number of this step, from 1. With `steps`: the last one ends with Done."},
                "steps": {"type": "integer"},
                "clear": {"type": "boolean"},
            }),
            &[],
            Effect::Edits,
        ),
        tool(
            "tour_state",
            "Read a Tour Answer",
            "APP_ONLY. What the person did on the tour's card: `answer` is next, previous, done (Next on the last step), stop or question (with the `question`), or null; it stays until the next tour_show. `tried` says they clicked the element. With `wait` (seconds, at most 50) it returns as soon as they answer; call it again while `answer` is null, or the card tells them you aren't listening.",
            json!({"wait": {"type": "number"}}),
            &[],
            Effect::ReadOnly,
        ),
        tool(
            "click",
            "Click",
            "APP_ONLY. Click at window coordinates (points).",
            json!({"x": {"type": "number"}, "y": {"type": "number"}, "button": {"type": "string"}, "count": {"type": "integer"}}),
            &["x", "y"],
            Effect::Files,
        ),
        tool(
            "drag",
            "Drag",
            "APP_ONLY. Drag with the primary button.",
            json!({"x": {"type": "number"}, "y": {"type": "number"}, "to_x": {"type": "number"}, "to_y": {"type": "number"}}),
            &["x", "y", "to_x", "to_y"],
            Effect::Files,
        ),
        tool(
            "key",
            "Press Key",
            "APP_ONLY. Press a key with modifiers.",
            json!({"key": {"type": "string"}, "cmd": {"type": "boolean"}, "shift": {"type": "boolean"}, "alt": {"type": "boolean"}, "ctrl": {"type": "boolean"}}),
            &["key"],
            Effect::Files,
        ),
    ]
}

fn text_result(v: &Value) -> Value {
    let text = serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string());
    json!({"content": [{"type": "text", "text": text}], "isError": false})
}

fn error_result(e: &str) -> Value {
    json!({"content": [{"type": "text", "text": e}], "isError": true})
}

/// The engine places each import at the same position, overwriting earlier clips on a shared destination.
fn check_import_audio_args(args: &Value) -> Result<(), String> {
    // A null argument is an omitted one, as in the engine.
    let present = |key: &str| args.get(key).filter(|value| !value.is_null());
    let path = present("path");
    if path.is_some_and(|path| !path.is_string()) {
        return Err("`path` must be a string".into());
    }
    let paths = match present("paths") {
        Some(paths) => {
            let paths = paths.as_array().ok_or("`paths` must be an array of strings")?;
            if let Some(index) = paths.iter().position(|path| !path.is_string()) {
                return Err(format!("entry {} in `paths` must be a string", index + 1));
            }
            paths.len()
        }
        None => 0,
    };
    // An empty list beside a `path` names no source.
    if path.is_some() && paths > 0 {
        return Err("supply either `path` or `paths`, not both".into());
    }
    let count = usize::from(path.is_some()) + paths;
    if count == 0 {
        return Err("`path` or `paths` required".into());
    }
    if count > 1 && (present("track").is_some() || args.get("new_tracks").and_then(Value::as_bool) == Some(false)) {
        return Err("import one file at a time onto an existing track".into());
    }
    Ok(())
}

impl<B: Backend> SoundcraftTools<B> {
    fn exec(&mut self, cmd: &str, params: Value) -> Result<Value, String> {
        if cmd == "file.import_audio" {
            check_import_audio_args(&params).map_err(|err| format!("bad parameters for `{cmd}`: {err}"))?;
        }
        self.backend.call("engine.execute", json!({"command": cmd, "params": params}))
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> Value {
        let a = |k: &str| args.get(k).cloned();
        let r: Result<Value, String> = match name {
            "list_commands" => self.backend.call("engine.commands", json!({"filter": a("filter")})),
            "execute" => {
                let Some(cmd) = args.get("command").and_then(Value::as_str) else { return error_result("`command` required") };
                self.exec(cmd, a("params").unwrap_or(json!({})))
            }
            "batch" => {
                let keep = args.get("keep_going").and_then(Value::as_bool).unwrap_or(false);
                let Some(calls) = args.get("calls").and_then(Value::as_array) else {
                    return error_result("`calls` must be an array");
                };
                if calls.len() > MAX_BATCH_CALLS {
                    return error_result(&format!("`calls` must contain at most {MAX_BATCH_CALLS} commands; no commands were executed"));
                }
                let mut out = Vec::new();
                let mut failed = false;
                for c in calls {
                    let Some(cmd) = c.get("command").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                        out.push(json!({"command": "", "ok": false, "error": "`command` required"}));
                        failed = true;
                        if !keep {
                            break;
                        }
                        continue;
                    };
                    let r = self.exec(cmd, c.get("params").cloned().unwrap_or(json!({})));
                    match r {
                        Ok(v) => out.push(json!({"command": cmd, "ok": true, "result": v})),
                        Err(e) => {
                            out.push(json!({"command": cmd, "ok": false, "error": e}));
                            failed = true;
                            if !keep {
                                break;
                            }
                        }
                    }
                }
                // Any failure sets isError so agents that only check that flag notice;
                // keep_going still runs the rest and the payload lists every call.
                if failed { Err(serde_json::to_string(&out).unwrap_or_default()) } else { Ok(json!(out)) }
            }
            "inspect_session" => self.backend.call("session.inspect", json!({"detail": a("detail")})),
            "new_session" => self.exec("session.new", args.clone()),
            "open_session" => self.exec("session.open", args.clone()),
            "save_session" => self.exec("session.save", args.clone()),
            "import_audio" => self.exec("file.import_audio", args.clone()),
            "bounce_mix" => self.exec("file.bounce_mix", args.clone()),
            "parity" => self.backend.call("engine.parity", json!({})),
            AGENT_FOLDERS_TOOL => self.backend.call("agent.folders", json!({})),
            "screenshot" => {
                let r = self.backend.call("ui.screenshot", args.clone());
                if let Ok(v) = &r
                    && let Some(b64) = v.get("png_base64").and_then(Value::as_str)
                {
                    return json!({"content": [{"type": "image", "data": b64, "mimeType": "image/png"}], "isError": false});
                }
                r
            }
            "ui_inspect" => self.backend.call("ui.inspect", json!({})),
            "ui_set" => self.backend.call("ui.set", a("state").unwrap_or(json!({}))),
            "menu_invoke" => self.backend.call("ui.menu.invoke", args.clone()),
            "tour_targets" => self.backend.call("ui.tour.targets", args.clone()),
            "tour_show" => self.backend.call("ui.tour.show", args.clone()),
            "tour_state" => self.backend.call("ui.tour.state", args.clone()),
            "click" => self.backend.call("ui.click", args.clone()),
            "drag" => self.backend.call("ui.drag", args.clone()),
            "key" => self.backend.call("ui.key", args.clone()),
            other => Err(format!("unknown tool `{other}`")),
        };
        match r {
            Ok(v) => text_result(&v),
            Err(e) => error_result(&e),
        }
    }
}

impl<B: Backend> Tools for SoundcraftTools<B> {
    fn instructions(&self) -> String {
        format!("{INSTRUCTIONS}\nBackend: {}.", self.backend.describe())
    }

    fn list(&mut self) -> Vec<Value> {
        tool_definitions()
    }

    fn call(&mut self, name: &str, args: &Value) -> Value {
        self.call_tool(name, args)
    }

    fn resources(&self) -> Vec<Value> {
        vec![
            json!({"uri": "soundcraft://session", "name": "Session", "mimeType": "application/json", "description": "The open session as JSON"}),
            json!({"uri": "soundcraft://commands", "name": "Commands", "mimeType": "application/json", "description": "All commands"}),
        ]
    }

    fn read_resource(&mut self, uri: &str) -> Option<Result<Contents, String>> {
        let r = match uri {
            "soundcraft://session" => self.backend.call("session.inspect", json!({"detail": "full"})),
            "soundcraft://commands" => self.backend.call("engine.commands", json!({})),
            _ => return None,
        };
        Some(r.map(|v| Contents::Text { mime_type: "application/json".into(), text: v.to_string() }))
    }
}

impl<B: Backend> Server<B> {
    pub fn new(backend: B) -> Self {
        let info = Info { name: "soundcraft", title: "SoundCraft", version: env!("CARGO_PKG_VERSION"), max_line: MAX_LINE_BYTES };
        let options = Options { website_url: None, tool_errors_as_results: true, strict_request_ids: false };
        Self { inner: craft_mcp_server::Server::new(info, SoundcraftTools { backend }).with_options(options) }
    }

    /// Dispatch a tool call.
    pub fn call_tool(&mut self, name: &str, args: &Value) -> Value {
        self.inner.tools().call_tool(name, args)
    }

    /// Borrow the underlying backend.
    pub fn backend(&mut self) -> &mut B {
        &mut self.inner.tools().backend
    }

    /// Handle one JSON-RPC message; returns the reply line (None for notifications).
    pub fn handle(&mut self, msg: &Value) -> Option<Value> {
        self.inner.handle(msg.clone())
    }

    /// Serve until EOF.
    pub fn serve(&mut self, input: impl BufRead, out: impl Write) -> std::io::Result<()> {
        self.inner.serve(input, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Headless;
    use soundcraft_engine::Engine;

    fn reply(line: &str) -> String {
        let mut server = Server::new(Headless::new(Engine::default()));
        let mut out = Vec::new();
        server.serve(line.as_bytes(), &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn listed_tools_have_titles_and_only_lookers_are_read_only() {
        let text = reply(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
        let v: Value = serde_json::from_str(text.trim()).unwrap();
        let tools = v["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), tool_definitions().len());
        let lookers = ["list_commands", "inspect_session", "parity", AGENT_FOLDERS_TOOL, "ui_inspect", "tour_targets", "tour_state"];
        let writers = ["execute", "batch", "new_session", "open_session", "save_session", "bounce_mix", "screenshot", "menu_invoke", "ui_set"];
        let file_readers = ["new_session", "open_session", "import_audio"];
        for t in tools {
            let name = t["name"].as_str().unwrap();
            assert!(t["title"].as_str().is_some_and(|s| !s.is_empty()), "{name} has no title");
            let read_only = t["annotations"]["readOnlyHint"].as_bool();
            assert_eq!(read_only, Some(lookers.contains(&name)), "{name} readOnlyHint");
            if writers.contains(&name) {
                assert_eq!(t["annotations"]["destructiveHint"], true, "{name} destructiveHint");
            }
            if file_readers.contains(&name) {
                assert_eq!(t["annotations"]["openWorldHint"], true, "{name} openWorldHint");
            }
        }
    }

    #[test]
    fn tools_list_advertises_accepted_import_audio_optional_values() {
        let text = reply(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
        let response: Value = serde_json::from_str(text.trim()).unwrap();
        let tools = response["result"]["tools"].as_array().unwrap();
        let import = tools.iter().find(|tool| tool["name"] == "import_audio").unwrap();
        let schema = &import["inputSchema"];
        let properties = &schema["properties"];

        assert_eq!(schema["required"], json!([]));
        assert_eq!(properties["path"]["type"], json!(["string", "null"]));
        assert_eq!(properties["paths"]["type"], json!(["array", "null"]));
        assert!(properties["paths"].get("minItems").is_none());
        assert_eq!(properties["paths"]["items"]["type"], "string");
        assert_eq!(properties["new_tracks"]["type"], json!(["boolean", "null"]));
        assert_eq!(properties["track"]["type"], json!(["string", "integer"]));
    }

    #[test]
    fn tools_list_advertises_optional_bounce_mix_options() {
        let text = reply(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
        let response: Value = serde_json::from_str(text.trim()).unwrap();
        let tools = response["result"]["tools"].as_array().unwrap();
        let bounce = tools.iter().find(|tool| tool["name"] == "bounce_mix").unwrap();
        let schema = &bounce["inputSchema"];
        let properties = &schema["properties"];

        assert_eq!(schema["required"], json!(["path"]));
        assert_eq!(properties["source"]["type"], "string");
        let source_description = properties["source"]["description"].as_str().unwrap();
        assert!(source_description.contains("Omit for the main mix"));
        assert!(source_description.contains("reserved \"main\" alias"));
        assert!(source_description.contains("case-insensitive"));
        assert!(source_description.contains("even if a bus has that name"));
        assert_eq!(properties["sample_rate"]["type"], "integer");
        assert_eq!(properties["dither"]["type"], "boolean");
        assert_eq!(properties["fold_down"]["type"], "string");
        assert_eq!(properties["target_lufs"]["minimum"], -70);
        assert_eq!(properties["target_lufs"]["maximum"], 0);
        assert_eq!(properties["true_peak_ceiling_db"]["minimum"], -30);
        assert_eq!(properties["true_peak_ceiling_db"]["maximum"], 0);
        assert!(properties["true_peak_ceiling_db"]["description"].as_str().unwrap().contains("Requires target_lufs"));
    }

    #[test]
    fn invalid_requests_get_an_invalid_request_error() {
        for input in ["[]", "42", "[1]", "\"x\""] {
            let text = reply(input);
            assert_eq!(text.lines().count(), 1, "input {input}: reply was {text:?}");
            let v: Value = serde_json::from_str(text.trim()).unwrap();
            let e = match &v {
                Value::Array(a) => a[0].clone(),
                other => other.clone(),
            };
            assert_eq!(e["error"]["code"], -32600, "input {input}");
            assert_eq!(e["id"], Value::Null, "input {input}");
        }
    }

    #[test]
    fn notifications_still_get_no_reply() {
        assert_eq!(reply(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), "");
        let v: Value = serde_json::from_str(reply(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).trim()).unwrap();
        assert_eq!(v["id"], 1);
    }

    #[test]
    fn stdio_initialize_negotiation_transcript() {
        let mut lines: Vec<Value> = craft_mcp_server::SUPPORTED_VERSIONS
            .iter()
            .enumerate()
            .map(|(i, version)| {
                json!({
                    "jsonrpc": "2.0",
                    "id": i + 1,
                    "method": "initialize",
                    "params": {"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "parity-client", "version": "1.0"}},
                })
            })
            .collect();
        lines.push(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "initialize",
            "params": {"protocolVersion": "1999-01-01", "capabilities": {}, "clientInfo": {"name": "parity-client", "version": "1.0"}},
        }));
        lines.push(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        lines.push(json!({"jsonrpc": "2.0", "id": 100, "method": "ping", "params": {}}));
        let input: String = lines.iter().map(|v| v.to_string() + "\n").collect();

        let mut server = Server::new(Headless::new(Engine::default()));
        let mut out = Vec::new();
        server.serve(input.as_bytes(), &mut out).unwrap();

        let replies: Vec<Value> = std::str::from_utf8(&out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(replies.len(), craft_mcp_server::SUPPORTED_VERSIONS.len() + 2);
        for (i, version) in craft_mcp_server::SUPPORTED_VERSIONS.iter().enumerate() {
            assert_eq!(replies[i]["id"], i + 1);
            assert_eq!(replies[i]["result"]["protocolVersion"], *version);
            assert_eq!(replies[i]["result"]["serverInfo"]["name"], "soundcraft");
        }
        let fallback = &replies[craft_mcp_server::SUPPORTED_VERSIONS.len()];
        assert_eq!(fallback["id"], 99);
        assert_eq!(fallback["result"]["protocolVersion"], PROTOCOL_VERSION);
        let ping = &replies[craft_mcp_server::SUPPORTED_VERSIONS.len() + 1];
        assert_eq!(ping["id"], 100);
        assert_eq!(ping["result"], json!({}));
    }

    #[test]
    fn stdio_cancel_and_batch_transcript() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1,\"reason\":\"client\"}}\n",
            "[]\n",
            "[{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":9}}]\n",
            "[{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"},{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}]\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\",\"params\":{}}\n"
        );
        let mut server = Server::new(Headless::new(Engine::default()));
        let mut out = Vec::new();
        server.serve(input.as_bytes(), &mut out).unwrap();

        let replies: Vec<Value> = std::str::from_utf8(&out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(replies.len(), 4, "{replies:?}");
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "soundcraft");
        assert_eq!(replies[1]["id"], Value::Null);
        assert_eq!(replies[1]["error"]["code"], -32600);
        assert_eq!(replies[2], json!([{"jsonrpc": "2.0", "id": 2, "result": {}}]));
        assert_eq!(replies[3], json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
    }
}
