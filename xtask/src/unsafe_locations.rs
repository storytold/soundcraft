//! Enforce the unsafe-code exception locations recorded in decision 0002.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{cargo_bin, root};
use serde_json::Value;
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{Attribute, Item, Meta, Token};

const ALLOWED_CRATE_OVERRIDES: &[(&str, &str)] =
    &[("crates/au-host/Cargo.toml", "deny"), ("crates/clap-host/Cargo.toml", "deny"), ("crates/vst3-host/Cargo.toml", "deny")];

// Mirrors the crate exemptions in the current workspace policy and the per-location
// exceptions in docs/decisions/0002-unsafe-code.md. Keep this table reviewable.
const ALLOWED_ITEM_OVERRIDES: &[(&str, &str, &str)] = &[
    ("crates/au-host/src/lib.rs", "mod", "ffi"),
    ("crates/clap-host/src/lib.rs", "mod", "ffi"),
    ("crates/clap-host/src/isolated.rs", "fn", "wait_readable"),
    ("crates/clap-host/src/isolated.rs", "fn", "reaped"),
    ("crates/vst3-host/src/lib.rs", "mod", "ffi"),
    ("crates/vst3-host/src/isolated.rs", "fn", "wait_readable"),
    ("crates/vst3-host/src/isolated.rs", "fn", "reaped"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_activation_mode"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_echo_memory"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "take_fixture_calls"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemLocation {
    path: String,
    kind: &'static str,
    name: String,
    depth: usize,
    external_module: bool,
    redirected_module: bool,
}

fn contains_path_override(meta: &Meta) -> bool {
    if meta.path().segments.last().is_some_and(|segment| segment.ident == "path") {
        return true;
    }
    if meta.path().segments.last().is_some_and(|segment| segment.ident == "cfg_attr") {
        let Meta::List(list) = meta else { return false };
        return list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|items| items.iter().skip(1).any(contains_path_override));
    }
    false
}

fn module_is_redirected(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| contains_path_override(&attr.meta))
}

fn lint_level_mentions_unsafe(meta: &Meta) -> bool {
    let Some(level) = meta.path().segments.last().map(|s| s.ident.to_string()) else { return false };
    if matches!(level.as_str(), "allow" | "expect" | "warn") {
        let Meta::List(list) = meta else { return false };
        return list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|items| items.iter().any(|item| item.path().segments.last().is_some_and(|s| s.ident == "unsafe_code")));
    }
    if level == "cfg_attr" {
        let Meta::List(list) = meta else { return false };
        return list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|items| items.iter().skip(1).any(lint_level_mentions_unsafe));
    }
    false
}

fn attribute_changes_unsafe_lint(attr: &Attribute) -> bool {
    lint_level_mentions_unsafe(&attr.meta)
}

fn allowed_item_location(file: &str, item: &ItemLocation, direct: bool) -> bool {
    let in_ffi_file = ["crates/clap-host/src/ffi.rs", "crates/vst3-host/src/ffi.rs", "crates/au-host/src/ffi.rs"].contains(&file);
    let in_clap_or_vst3_ffi_tree = ["crates/clap-host/src/ffi.rs", "crates/vst3-host/src/ffi.rs"]
        .iter()
        .any(|root| file == *root || root.strip_suffix(".rs").is_some_and(|dir| file.starts_with(&format!("{dir}/"))));
    in_ffi_file
        || in_clap_or_vst3_ffi_tree
        || (direct
            && item.depth == 0
            && (item.kind != "mod" || item.external_module && !item.redirected_module)
            && ALLOWED_ITEM_OVERRIDES.iter().any(|(path, kind, name)| *path == item.path && *kind == item.kind && *name == item.name))
}

struct LocationVisitor {
    file: String,
    current_item: Option<ItemLocation>,
    direct_item_attributes: HashSet<usize>,
    item_depth: usize,
    problems: Vec<String>,
}

impl LocationVisitor {
    fn visit_item_with_location<F>(&mut self, attrs: &[Attribute], location: ItemLocation, walk: F)
    where
        F: FnOnce(&mut Self),
    {
        let previous_item = self.current_item.replace(location);
        let pointers: Vec<usize> = attrs.iter().map(|attr| attr as *const Attribute as usize).collect();
        self.direct_item_attributes.extend(pointers.iter().copied());
        self.item_depth += 1;
        walk(self);
        self.item_depth -= 1;
        for pointer in pointers {
            self.direct_item_attributes.remove(&pointer);
        }
        self.current_item = previous_item;
    }
}

impl<'ast> Visit<'ast> for LocationVisitor {
    fn visit_item(&mut self, item: &'ast Item) {
        match item {
            Item::Fn(function) => self.visit_item_with_location(
                &function.attrs,
                ItemLocation {
                    path: self.file.clone(),
                    kind: "fn",
                    name: function.sig.ident.to_string(),
                    depth: self.item_depth,
                    external_module: false,
                    redirected_module: false,
                },
                |visitor| syn::visit::visit_item_fn(visitor, function),
            ),
            Item::Mod(module) => self.visit_item_with_location(
                &module.attrs,
                ItemLocation {
                    path: self.file.clone(),
                    kind: "mod",
                    name: module.ident.to_string(),
                    depth: self.item_depth,
                    external_module: module.content.is_none(),
                    redirected_module: module_is_redirected(&module.attrs),
                },
                |visitor| syn::visit::visit_item_mod(visitor, module),
            ),
            _ => {
                self.item_depth += 1;
                syn::visit::visit_item(self, item);
                self.item_depth -= 1;
            }
        }
    }

    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        if !attribute_changes_unsafe_lint(attr) {
            return;
        }
        let direct = self.direct_item_attributes.contains(&(attr as *const Attribute as usize));
        let allowed = self.current_item.as_ref().is_some_and(|item| allowed_item_location(&self.file, item, direct));
        if !allowed {
            let location =
                self.current_item.as_ref().map_or_else(|| "crate or non-item scope".to_string(), |item| format!("{} {}", item.kind, item.name));
            self.problems.push(format!("{}: unsafe_code lint override at unlisted {location}", self.file));
        }
    }
}

fn root_lint_setting(root_manifest: &toml::Value) -> Option<&str> {
    root_manifest.get("workspace")?.get("lints")?.get("rust")?.get("unsafe_code")?.as_str()
}

fn package_lint_state(manifest: &toml::Value) -> (bool, Option<&toml::Value>) {
    let lints = manifest.get("lints");
    let inherited = lints.and_then(|v| v.get("workspace")).and_then(toml::Value::as_bool) == Some(true);
    let local = lints.and_then(|v| v.get("rust")).and_then(|v| v.get("unsafe_code"));
    (inherited && local.is_none(), local)
}

fn relative(root: &Path, path: &Path) -> Result<String, String> {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .map_err(|_| format!("{} is outside workspace root {}", path.display(), root.display()))
}

fn check_package_manifest(path: &str, text: &str, problems: &mut Vec<String>) -> Result<(), String> {
    let manifest: toml::Value = toml::from_str(text).map_err(|e| format!("{path}: {e}"))?;
    let (inherits, local) = package_lint_state(&manifest);
    let expected = ALLOWED_CRATE_OVERRIDES.iter().find(|(expected_path, _)| *expected_path == path).map(|(_, level)| *level);
    match (expected, inherits, local) {
        (Some(expected_level), false, Some(actual)) if actual.as_str() == Some(expected_level) => Ok(()),
        (Some(expected_level), _, _) => {
            problems.push(format!("{path}: listed crate exception must locally set unsafe_code = {expected_level:?}"));
            Ok(())
        }
        (None, true, None) => Ok(()),
        (None, _, Some(actual)) => {
            problems.push(format!("{path}: unlisted local unsafe_code = {actual} override"));
            Ok(())
        }
        (None, false, None) => {
            problems.push(format!("{path}: crate does not inherit workspace unsafe_code and is unlisted"));
            Ok(())
        }
    }
}

fn collect_rust_files(dir: &Path, package_manifests: &HashSet<PathBuf>, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| format!("{}: {e}", path.display()))?;
        if kind.is_dir() {
            let name = entry.file_name();
            if name == ".git" || name == "target" {
                continue;
            }
            let nested_manifest = path.join("Cargo.toml");
            if nested_manifest.is_file() {
                let canonical = nested_manifest.canonicalize().map_err(|e| format!("{}: {e}", nested_manifest.display()))?;
                if !package_manifests.contains(&canonical) {
                    continue;
                }
            }
            collect_rust_files(&path, package_manifests, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

fn scan_source_file(root: &Path, path: &Path, problems: &mut Vec<String>) -> Result<(), String> {
    let relative_path = relative(root, path)?;
    let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let parsed = syn::parse_file(&source).map_err(|e| format!("{relative_path}: {e}"))?;
    let mut visitor =
        LocationVisitor { file: relative_path, current_item: None, direct_item_attributes: HashSet::new(), item_depth: 0, problems: Vec::new() };
    visitor.visit_file(&parsed);
    problems.extend(visitor.problems);
    Ok(())
}

fn check_workspace() -> Result<(), String> {
    let root = root().canonicalize().map_err(|e| e.to_string())?;
    let root_text = fs::read_to_string(root.join("Cargo.toml")).map_err(|e| e.to_string())?;
    let root_manifest: toml::Value = toml::from_str(&root_text).map_err(|e| format!("Cargo.toml: {e}"))?;
    let mut problems = Vec::new();
    if root_lint_setting(&root_manifest) != Some("forbid") {
        problems.push("Cargo.toml: workspace rust.unsafe_code must remain forbid".to_string());
    }

    let metadata = Command::new(cargo_bin())
        .args(["metadata", "--locked", "--format-version", "1", "--no-deps"])
        .current_dir(&root)
        .output()
        .map_err(|e| e.to_string())?;
    if !metadata.status.success() {
        return Err(format!("cargo metadata failed with {}", metadata.status));
    }
    let workspace: Value = serde_json::from_slice(&metadata.stdout).map_err(|e| e.to_string())?;
    let packages = workspace["packages"].as_array().ok_or("cargo metadata omitted packages")?;
    let mut package_manifests = HashSet::new();
    let mut source_roots = Vec::new();
    for package in packages {
        let manifest_path = PathBuf::from(package["manifest_path"].as_str().ok_or("package omitted manifest_path")?);
        let canonical_manifest = manifest_path.canonicalize().map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let manifest_rel = relative(&root, &canonical_manifest)?;
        let text = fs::read_to_string(&canonical_manifest).map_err(|e| format!("{}: {e}", canonical_manifest.display()))?;
        check_package_manifest(&manifest_rel, &text, &mut problems)?;
        source_roots.push(canonical_manifest.parent().ok_or("manifest has no parent")?.to_path_buf());
        package_manifests.insert(canonical_manifest);
    }
    for (path, _) in ALLOWED_CRATE_OVERRIDES {
        if !package_manifests.contains(&root.join(path).canonicalize().map_err(|e| format!("{path}: {e}"))?) {
            problems.push(format!("{path}: expected crate is not a workspace member"));
        }
    }

    let mut files = Vec::new();
    for source_root in source_roots {
        collect_rust_files(&source_root, &package_manifests, &mut files)?;
    }
    files.sort();
    files.dedup();
    for path in files {
        scan_source_file(&root, &path, &mut problems)?;
    }
    if problems.is_empty() {
        println!("unsafe-locations: ok");
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

pub fn check() -> Result<(), String> {
    check_workspace()
}

#[cfg(test)]
fn check_source(path: &str, source: &str) -> Vec<String> {
    let Ok(parsed) = syn::parse_file(source) else { return vec![format!("{path}: invalid Rust source")] };
    let mut visitor =
        LocationVisitor { file: path.into(), current_item: None, direct_item_attributes: HashSet::new(), item_depth: 0, problems: Vec::new() };
    visitor.visit_file(&parsed);
    visitor.problems
}

#[cfg(test)]
mod tests {
    use super::{check_package_manifest, check_source};

    #[test]
    fn allows_only_the_listed_function_when_file_has_multiple_functions() {
        let source = "#[allow(unsafe_code)] fn wait_readable() {}\n#[allow(unsafe_code)] fn added_function() {}";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("added_function"));
    }

    #[test]
    fn rejects_an_unlisted_module() {
        let problems = check_source("crates/clap-host/src/lib.rs", "#[allow(unsafe_code)] mod added; ");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("added"));
    }

    #[test]
    fn rejects_a_nested_same_name_function_and_inline_ffi_module() {
        let source = "#[allow(unsafe_code)] fn wait_readable() {}\nmod nested { #[allow(unsafe_code)] fn wait_readable() {} }\n#[allow(unsafe_code)] mod added {}";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 2);
        assert!(problems.iter().any(|problem| problem.contains("wait_readable")));
        assert!(problems.iter().any(|problem| problem.contains("mod added")));
    }

    #[test]
    fn rejects_const_nested_function() {
        let source = "const _: () = { #[allow(unsafe_code)] fn wait_readable() {} };";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn rejects_inline_and_redirected_ffi_root() {
        let source = "#[allow(unsafe_code)] mod ffi {}\n#[allow(unsafe_code)] #[path = \"other.rs\"] mod ffi;\n#[allow(unsafe_code)] #[cfg_attr(unix, path = \"other.rs\")] mod ffi;";
        let problems = check_source("crates/clap-host/src/lib.rs", source);
        assert_eq!(problems.len(), 3);
    }

    #[test]
    fn rejects_a_local_crate_override_without_a_table_entry() {
        let mut problems = Vec::new();
        check_package_manifest("crates/engine/Cargo.toml", "[package]\nname='soundcraft-engine'\n[lints.rust]\nunsafe_code='deny'\n", &mut problems)
            .unwrap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("unlisted local unsafe_code"));
    }

    #[test]
    fn rejects_a_non_string_local_crate_override() {
        let mut problems = Vec::new();
        check_package_manifest(
            "crates/engine/Cargo.toml",
            "[package]\nname='soundcraft-engine'\n[lints]\nworkspace=true\n[lints.rust]\nunsafe_code={level='allow', priority=1}\n",
            &mut problems,
        )
        .unwrap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("unlisted local unsafe_code"));
    }

    #[test]
    fn detects_cfg_attr_expect_and_warn_overrides() {
        let source = "#[cfg_attr(unix, expect(unsafe_code))] fn unexpected() {}\n#[warn(unsafe_code)] fn also_unexpected() {}";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 2);
    }

    #[test]
    fn rejects_audio_unit_ffi_subdirectory_but_allows_clap_ffi_tree() {
        let au = check_source("crates/au-host/src/ffi/nested.rs", "#[allow(unsafe_code)] fn helper() {}");
        let clap = check_source("crates/clap-host/src/ffi/nested.rs", "#[allow(unsafe_code)] fn helper() {}");
        assert_eq!(au.len(), 1);
        assert!(clap.is_empty());
    }
}
