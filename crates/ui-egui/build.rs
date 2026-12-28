//! Bake the contributor credits into the binary as static Rust tables. Nothing is read at run time.
//!
//! - contributors/contributors.json: commit stats per GitHub username, with a mark for whose people.toml
//!   entry is verified.
//! - contributors/people.toml: the names people chose for themselves. A name is used only when the
//!   JSON says the entry was verified (`people_entry`).
//!
//! A missing or malformed file gives empty tables (or no names) and a warning.
//!
//! It also embeds JetBrains Mono, the monospace face, from the craft-fonts checkout `CRAFT_FONTS_DIR` names, into
//! `OUT_DIR/mono_face.rs` (`fonts.rs` includes it). Unset, or a checkout without the face, embeds nothing and
//! monospace text draws in egui's Hack. A checkout that lists the face but cannot give it is a warning, and an error
//! with `CRAFT_FONTS_REQUIRED=1`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

const MONO_FAMILY: &str = "JetBrains Mono";
/// The manifests of a craft-fonts checkout that may list the face: the default one and the opt-in Latin one.
const FONT_MANIFESTS: [&str; 2] = ["fonts/manifest.txt", "fonts/latin-manifest.txt"];

fn main() {
    write_mono_face();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contributors");
    let json = read(&dir.join("contributors.json"), "the About window shows no contributors", |t| {
        serde_json::from_str::<Value>(t).map_err(|e| e.to_string())
    })
    .unwrap_or(Value::Null);
    let people = read(&dir.join("people.toml"), "contributors are shown by username only", |t| t.parse::<toml::Table>().map_err(|e| e.to_string()))
        .unwrap_or_default();
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("credits.rs");
    if let Err(e) = std::fs::write(&out, generate(&json, &people)) {
        println!("cargo::warning=writing {}: {e}", out.display());
    }
}

/// Writes the `Option<&[u8]>` expression of the monospace face.
fn write_mono_face() {
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_DIR");
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_REQUIRED");
    let required = std::env::var_os("CRAFT_FONTS_REQUIRED").is_some_and(|v| v == "1");
    let dir = std::env::var_os("CRAFT_FONTS_DIR").filter(|d| !d.is_empty()).map(PathBuf::from);
    let face = match dir.as_deref().map(mono_face) {
        None if required => Err("CRAFT_FONTS_DIR is not set".to_owned()),
        None => Ok(None),
        Some(face) => face,
    };
    let path = face.unwrap_or_else(|e| {
        println!("cargo::{}=building without {MONO_FAMILY}: {e}", if required { "error" } else { "warning" });
        None
    });
    let table = path.map_or_else(|| "None".to_owned(), |p| format!("Some(include_bytes!({p:?}))"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("mono_face.rs");
    if let Err(e) = std::fs::write(&out, table) {
        println!("cargo::error=writing {}: {e}", out.display());
    }
}

/// The face's file in the craft-fonts checkout `dir`: the Regular style, else the first one listed. `None` when no
/// manifest lists the family, which is a checkout older than the face, not a broken one.
fn mono_face(dir: &Path) -> Result<Option<String>, String> {
    let mut faces = Vec::new();
    for name in FONT_MANIFESTS {
        let path = dir.join(name);
        println!("cargo::rerun-if-changed={}", path.display());
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            // Only the default manifest is in every checkout.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && name != FONT_MANIFESTS[0] => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let entries = craft_fonts_build::parse_manifest(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        faces.extend(entries.into_iter().filter(|f| f.family == MONO_FAMILY));
    }
    let Some(face) = faces.iter().find(|f| f.style == "Regular").or(faces.first()) else {
        println!("cargo::warning=this craft-fonts checkout has no {MONO_FAMILY}: monospace text draws in Hack");
        return Ok(None);
    };
    let file = dir.join(&face.file);
    println!("cargo::rerun-if-changed={}", file.display());
    let file = file
        .canonicalize()
        // Opened here, so a file that cannot be read is reported like a missing one, not by `include_bytes!`.
        .and_then(|path| std::fs::File::open(&path).map(|_| path))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    file.to_str().map(|p| Some(p.to_owned())).ok_or_else(|| format!("{}: the path is not UTF-8", file.display()))
}

fn read<T>(path: &std::path::Path, fallback: &str, parse: impl Fn(&str) -> Result<T, String>) -> Option<T> {
    println!("cargo::rerun-if-changed={}", path.display());
    let r = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| parse(&t));
    if let Err(e) = &r {
        println!("cargo::warning={}: {e}; {fallback}", path.display());
    }
    r.ok()
}

/// A non-empty string field of someone's people.toml entry, as a Rust `Option<&str>` literal.
fn name(v: Option<&str>) -> String {
    match v.map(str::trim).filter(|s| !s.is_empty()) {
        Some(x) => format!("Some({x:?})"),
        None => "None".into(),
    }
}

fn s(v: &Value, k: &str) -> String {
    format!("{:?}", v.get(k).and_then(Value::as_str).unwrap_or(""))
}

fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn rows(json: &Value, k: &str) -> Vec<Value> {
    json.get(k).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn generate(json: &Value, people: &toml::Table) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "pub static TOTAL_COMMITS: u64 = {};", n(json, "commits"));
    let _ = writeln!(o, "pub static CONTRIBUTORS: &[Contributor] = &[");
    for c in rows(json, "contributors") {
        let login = c.get("login").and_then(Value::as_str).unwrap_or("");
        if login.is_empty() {
            continue;
        }
        // Names only from a verified, self-chosen people.toml entry.
        let entry = people.get("people").and_then(|p| p.get(login)).filter(|_| c.get("people_entry").and_then(Value::as_bool) == Some(true));
        let field = |k: &str| entry.and_then(|e| e.get(k)).and_then(toml::Value::as_str);
        let synced = entry.and_then(|e| e.get("sync_github_name")).and_then(toml::Value::as_bool) == Some(true);
        let display = field("display_name")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| if synced { c.get("github_name").and_then(Value::as_str) } else { None });
        let _ = writeln!(
            o,
            "    Contributor {{ login: {login:?}, display_name: {}, real_name: {}, prs: {}, commits: {}, lines_added: {}, lines_deleted: {}, binary_added: {}, binary_deleted: {}, first_commit: {}, last_commit: {} }},",
            name(display),
            name(field("real_name")),
            n(&c, "prs"),
            n(&c, "commits"),
            n(&c, "lines_added"),
            n(&c, "lines_deleted"),
            n(&c, "binary_added"),
            n(&c, "binary_deleted"),
            s(&c, "first_commit"),
            s(&c, "last_commit"),
        );
    }
    let _ = writeln!(o, "];");
    let _ = writeln!(o, "pub static MODELS: &[Model] = &[");
    for m in rows(json, "models") {
        let _ = writeln!(
            o,
            "    Model {{ company: {}, model: {}, version: {}, commits: {}, lines_added: {}, lines_deleted: {} }},",
            s(&m, "company"),
            s(&m, "model"),
            s(&m, "version"),
            n(&m, "commits"),
            n(&m, "lines_added"),
            n(&m, "lines_deleted"),
        );
    }
    let _ = writeln!(o, "];");
    o
}
