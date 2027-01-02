//! Enforce the unsafe-code exception locations recorded in decision 0002.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{cargo_bin, root};
use proc_macro2::{Delimiter, TokenTree};
use serde_json::Value;
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{Attribute, Item, Meta, Token};

const ALLOWED_CRATE_OVERRIDES: &[(&str, &str)] = &[
    ("crates/au-host/Cargo.toml", "deny"),
    ("crates/clap-host/Cargo.toml", "deny"),
    ("crates/vst3-host/Cargo.toml", "deny"),
    ("crates/wasapi-host/Cargo.toml", "deny"),
    ("crates/winmm-midi/Cargo.toml", "deny"),
];

// Mirrors the crate exemptions in the current workspace policy and the per-location
// exceptions in docs/decisions/0002-unsafe-code.md. Keep this table reviewable.
const ALLOWED_ITEM_OVERRIDES: &[(&str, &str, &str)] = &[
    ("crates/au-host/src/lib.rs", "mod", "ffi"),
    ("crates/clap-host/src/lib.rs", "mod", "ffi"),
    ("crates/vst3-host/src/lib.rs", "mod", "ffi"),
    ("crates/wasapi-host/src/lib.rs", "mod", "ffi"),
    ("crates/winmm-midi/src/lib.rs", "mod", "ffi"),
    ("crates/clap-host/tests/editor_main_thread.rs", "fn", "hand_out_messages"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_activation_mode"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_echo_memory"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_one_copy"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_gain_hidden"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_gain_shown_doubled"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "take_fixture_calls"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "set_fixture_messages"),
    ("crates/vst3-host/tests/common/mod.rs", "fn", "take_fixture_messages"),
    ("crates/vst3-host/tests/editor_main_thread.rs", "fn", "a_plugin_that_goes_leaves_no_message_behind"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemLocation {
    path: String,
    kind: &'static str,
    name: String,
    depth: usize,
    external_module: bool,
    redirected_module: bool,
    platform: Option<&'static str>,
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

fn collect_path_overrides(meta: &Meta, paths: &mut Vec<Option<String>>) {
    if meta.path().segments.last().is_some_and(|segment| segment.ident == "path") {
        let value = match meta {
            Meta::NameValue(value) => match &value.value {
                syn::Expr::Lit(expression) => match &expression.lit {
                    syn::Lit::Str(path) => Some(path.value()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        paths.push(value);
    } else if meta.path().segments.last().is_some_and(|segment| segment.ident == "cfg_attr")
        && let Meta::List(list) = meta
        && let Ok(items) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
    {
        for item in items.iter().skip(1) {
            collect_path_overrides(item, paths);
        }
    }
}

fn module_path_values(attrs: &[Attribute]) -> Vec<Option<String>> {
    let mut paths = Vec::new();
    for attr in attrs {
        collect_path_overrides(&attr.meta, &mut paths);
    }
    paths
}

fn ffi_path_stays_in_scope(file: &str, path: &str) -> bool {
    if path.contains('\\') || path.contains(':') || path.starts_with('/') || path.split('/').any(str::is_empty) {
        return false;
    }
    let ffi_root = if file.starts_with("crates/clap-host/src/ffi") {
        "crates/clap-host/src/ffi"
    } else if file.starts_with("crates/vst3-host/src/ffi") {
        "crates/vst3-host/src/ffi"
    } else {
        return false;
    };
    let Some(parent) = file.rsplit_once('/') else { return false };
    let mut resolved: Vec<String> = parent.0.split('/').map(str::to_owned).collect();
    for component in path.split('/') {
        match component {
            "." => {}
            ".." => {
                if resolved.pop().is_none() {
                    return false;
                }
            }
            other => resolved.push(other.to_owned()),
        }
    }
    let resolved = resolved.join("/");
    resolved.starts_with(&format!("{ffi_root}/"))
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

fn allowed_ffi_file_scope(file: &str) -> bool {
    [
        "crates/clap-host/src/ffi.rs",
        "crates/vst3-host/src/ffi.rs",
        "crates/au-host/src/ffi.rs",
        "crates/wasapi-host/src/ffi.rs",
        "crates/winmm-midi/src/ffi.rs",
    ]
    .contains(&file)
}

fn allowed_ffi_location(file: &str) -> bool {
    allowed_ffi_file_scope(file) || ["crates/clap-host/src/ffi", "crates/vst3-host/src/ffi"].iter().any(|root| file.starts_with(&format!("{root}/")))
}

fn configured_platform(attrs: &[Attribute]) -> Option<&'static str> {
    attrs.iter().find_map(|attr| {
        if !attr.path().is_ident("cfg") {
            return None;
        }
        match attr.parse_args::<Meta>().ok()? {
            Meta::Path(path) if path.is_ident("unix") => Some("unix"),
            Meta::Path(path) if path.is_ident("windows") => Some("windows"),
            _ => None,
        }
    })
}

fn unsafe_block_expression(expr: &syn::Expr) -> Option<&syn::Expr> {
    let syn::Expr::Unsafe(unsafe_expr) = expr else { return None };
    if unsafe_expr.block.stmts.len() != 1 {
        return None;
    }
    let syn::Stmt::Expr(expression, None) = &unsafe_expr.block.stmts[0] else { return None };
    Some(expression)
}

fn unsafe_block_matches_call(expr: &syn::Expr, expected: &str) -> bool {
    let Some(actual) = unsafe_block_expression(expr) else { return false };
    let Ok(syn::Expr::Call(expected)) = syn::parse_str::<syn::Expr>(expected) else { return false };
    let syn::Expr::Call(actual) = actual else { return false };
    actual.attrs == expected.attrs && actual.func == expected.func && actual.args.iter().eq(expected.args.iter())
}

fn approved_statement_override(file: &str, item: &ItemLocation, local: &syn::Local) -> bool {
    if item.depth != 0 || item.kind != "fn" || !matches!(file, "crates/clap-host/src/isolated.rs" | "crates/vst3-host/src/isolated.rs") {
        return false;
    }
    let syn::Pat::Ident(pattern) = &local.pat else { return false };
    let Some(initializer) = &local.init else { return false };
    let binding = pattern.ident.to_string();
    let expected = match (item.name.as_str(), item.platform, binding.as_str()) {
        ("wait_readable", Some("unix"), "n") => "libc::poll(&mut p, 1, ms)",
        ("wait_readable", Some("windows"), "ok") => {
            "windows_sys::Win32::System::Pipes::PeekNamedPipe(out.as_raw_handle(), std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut())"
        }
        ("reaped", Some("unix"), "r") => "libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG)",
        _ => return false,
    };
    unsafe_block_matches_call(&initializer.expr, expected)
}

fn token_stream_has_unsafe_override(tokens: proc_macro2::TokenStream) -> bool {
    let trees: Vec<_> = tokens.into_iter().collect();
    for (index, tree) in trees.iter().enumerate() {
        if matches!(tree, TokenTree::Punct(punct) if punct.as_char() == '#') {
            let group_index =
                if matches!(trees.get(index + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == '!') { index + 2 } else { index + 1 };
            if let Some(TokenTree::Group(group)) = trees.get(group_index)
                && group.delimiter() == Delimiter::Bracket
                && syn::parse2::<Meta>(group.stream()).is_ok_and(|meta| lint_level_mentions_unsafe(&meta))
            {
                return true;
            }
        }
        if let TokenTree::Group(group) = tree
            && token_stream_has_unsafe_override(group.stream())
        {
            return true;
        }
    }
    false
}

fn token_stream_has_include_macro(tokens: proc_macro2::TokenStream) -> bool {
    let trees: Vec<_> = tokens.into_iter().collect();
    for (index, tree) in trees.iter().enumerate() {
        if matches!(tree, TokenTree::Ident(ident) if ident == "include")
            && matches!(trees.get(index + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == '!')
            && matches!(trees.get(index + 2), Some(TokenTree::Group(_)))
        {
            return true;
        }
        if let TokenTree::Group(group) = tree
            && token_stream_has_include_macro(group.stream())
        {
            return true;
        }
    }
    false
}

fn has_local_unsafe_deny(file: &str) -> bool {
    ALLOWED_CRATE_OVERRIDES.iter().any(|(manifest, _)| manifest.strip_suffix("Cargo.toml").is_some_and(|root| file.starts_with(root)))
}

fn allowed_item_location(file: &str, item: &ItemLocation, direct: bool) -> bool {
    allowed_ffi_location(file)
        || (direct
            && item.depth == 0
            && (item.kind != "mod" || item.external_module && !item.redirected_module)
            && ALLOWED_ITEM_OVERRIDES.iter().any(|(path, kind, name)| *path == item.path && *kind == item.kind && *name == item.name))
}

struct LocationVisitor {
    file: String,
    current_item: Option<ItemLocation>,
    direct_item_attributes: HashSet<usize>,
    approved_statement_attributes: HashSet<usize>,
    explicit_module_sources: Vec<Option<String>>,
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
                    platform: configured_platform(&function.attrs),
                },
                |visitor| syn::visit::visit_item_fn(visitor, function),
            ),
            Item::Mod(module) => {
                let file = self.file.clone();
                let paths = module_path_values(&module.attrs);
                if !paths.is_empty() && (module.content.is_some() || self.item_depth != 0) {
                    self.problems
                        .push(format!("{}: explicit module source inside an inline or nested module has an ambiguous base directory", self.file));
                }
                self.explicit_module_sources.extend(paths.iter().cloned());
                self.visit_item_with_location(
                    &module.attrs,
                    ItemLocation {
                        path: self.file.clone(),
                        kind: "mod",
                        name: module.ident.to_string(),
                        depth: self.item_depth,
                        external_module: module.content.is_none(),
                        redirected_module: module_is_redirected(&module.attrs),
                        platform: None,
                    },
                    |visitor| {
                        if allowed_ffi_location(&file) {
                            for path in paths {
                                if !path.as_deref().is_some_and(|path| ffi_path_stays_in_scope(&file, path)) {
                                    visitor.problems.push(format!("{}: module path escapes the reviewed FFI scope", visitor.file));
                                }
                            }
                        }
                        syn::visit::visit_item_mod(visitor, module)
                    },
                );
            }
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
        let statement = self.approved_statement_attributes.contains(&(attr as *const Attribute as usize));
        let allowed = statement
            || self.current_item.as_ref().map_or_else(|| allowed_ffi_location(&self.file), |item| allowed_item_location(&self.file, item, direct));
        if !allowed {
            let location =
                self.current_item.as_ref().map_or_else(|| "crate or non-item scope".to_string(), |item| format!("{} {}", item.kind, item.name));
            self.problems.push(format!("{}: unsafe_code lint override at unlisted {location}", self.file));
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        let approved = self.current_item.as_ref().is_some_and(|item| approved_statement_override(&self.file, item, local));
        let pointers: Vec<usize> = if approved { local.attrs.iter().map(|attr| attr as *const Attribute as usize).collect() } else { Vec::new() };
        self.approved_statement_attributes.extend(pointers.iter().copied());
        syn::visit::visit_local(self, local);
        for pointer in pointers {
            self.approved_statement_attributes.remove(&pointer);
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if has_local_unsafe_deny(&self.file)
            && (mac.path.segments.last().is_some_and(|segment| segment.ident == "include") || token_stream_has_include_macro(mac.tokens.clone()))
        {
            self.problems.push(format!("{}: include! is not allowed in a crate with local unsafe_code exceptions", self.file));
        }
        if token_stream_has_unsafe_override(mac.tokens.clone()) && !allowed_ffi_location(&self.file) {
            self.problems.push(format!("{}: unsafe_code lint override in macro token stream has no reviewed location", self.file));
        }
        syn::visit::visit_macro(self, mac);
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

fn explicit_module_source_is_scanned(file: &Path, source: &str, scanned_files: &HashSet<PathBuf>) -> bool {
    if source.contains('\\') || source.contains(':') || Path::new(source).is_absolute() {
        return false;
    }
    file.parent().map(|parent| parent.join(source)).and_then(|path| path.canonicalize().ok()).is_some_and(|path| scanned_files.contains(&path))
}

fn explicit_module_source_problems(file: &Path, relative_file: &str, sources: &[Option<String>], scanned_files: &HashSet<PathBuf>) -> Vec<String> {
    sources
        .iter()
        .filter_map(|source| match source {
            Some(source) if explicit_module_source_is_scanned(file, source, scanned_files) => None,
            Some(source) => Some(format!("{relative_file}: explicit module source {source:?} is missing or outside the scanned Rust source set")),
            None => Some(format!("{relative_file}: explicit module source is not a literal relative path")),
        })
        .collect()
}

fn scan_source_file(root: &Path, path: &Path, scanned_files: &HashSet<PathBuf>, problems: &mut Vec<String>) -> Result<(), String> {
    let relative_path = relative(root, path)?;
    let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let parsed = syn::parse_file(&source).map_err(|e| format!("{relative_path}: {e}"))?;
    let mut visitor = LocationVisitor {
        file: relative_path,
        current_item: None,
        direct_item_attributes: HashSet::new(),
        approved_statement_attributes: HashSet::new(),
        explicit_module_sources: Vec::new(),
        item_depth: 0,
        problems: Vec::new(),
    };
    visitor.visit_file(&parsed);
    let module_source_problems = explicit_module_source_problems(path, &visitor.file, &visitor.explicit_module_sources, scanned_files);
    visitor.problems.extend(module_source_problems);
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
    let scanned_files: HashSet<PathBuf> =
        files.iter().map(|path| path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))).collect::<Result<_, _>>()?;
    for path in files {
        scan_source_file(&root, &path, &scanned_files, &mut problems)?;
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
    let mut visitor = LocationVisitor {
        file: path.into(),
        current_item: None,
        direct_item_attributes: HashSet::new(),
        approved_statement_attributes: HashSet::new(),
        explicit_module_sources: Vec::new(),
        item_depth: 0,
        problems: Vec::new(),
    };
    visitor.visit_file(&parsed);
    visitor.problems
}

#[cfg(test)]
mod tests {
    use super::{check_package_manifest, check_source};

    #[test]
    fn rejects_function_wide_allow_even_on_a_listed_statement_function() {
        let source = "#[allow(unsafe_code)] fn wait_readable() {}\n#[allow(unsafe_code)] fn added_function() {}";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 2);
        assert!(problems.iter().any(|problem| problem.contains("wait_readable")));
        assert!(problems.iter().any(|problem| problem.contains("added_function")));
    }

    #[test]
    fn rejects_an_unlisted_module() {
        let problems = check_source("crates/clap-host/src/lib.rs", "#[allow(unsafe_code)] mod added; ");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("added"));
    }

    #[test]
    fn rejects_top_level_and_nested_same_name_functions_and_inline_ffi_module() {
        let source = "#[allow(unsafe_code)] fn wait_readable() {}\nmod nested { #[allow(unsafe_code)] fn wait_readable() {} }\n#[allow(unsafe_code)] mod added {}";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 3);
        assert_eq!(problems.iter().filter(|problem| problem.contains("wait_readable")).count(), 2);
        assert!(problems.iter().any(|problem| problem.contains("mod added")));
    }

    #[test]
    fn rejects_explicit_module_sources_outside_the_scanned_rust_set() {
        let root = super::root().canonicalize().unwrap();
        let file = root.join("xtask/src/unsafe_locations.rs").canonicalize().unwrap();
        let main = root.join("xtask/src/main.rs").canonicalize().unwrap();
        let scanned = std::collections::HashSet::from([main]);
        let parse_sources = |source: &str| {
            let parsed = syn::parse_file(source).unwrap();
            let mut visitor = super::LocationVisitor {
                file: "xtask/src/unsafe_locations.rs".into(),
                current_item: None,
                direct_item_attributes: std::collections::HashSet::new(),
                approved_statement_attributes: std::collections::HashSet::new(),
                explicit_module_sources: Vec::new(),
                item_depth: 0,
                problems: Vec::new(),
            };
            syn::visit::Visit::visit_file(&mut visitor, &parsed);
            visitor.explicit_module_sources
        };
        let supported = parse_sources("#[path = \"main.rs\"] mod direct; #[cfg_attr(unix, path = \"main.rs\")] mod conditional;");
        assert_eq!(supported.len(), 2);
        assert!(super::explicit_module_source_problems(&file, "xtask/src/unsafe_locations.rs", &supported, &scanned).is_empty());
        let alternate_suffix = root.join("xtask/Cargo.toml");
        assert!(alternate_suffix.is_file());
        let skipped = parse_sources("#[path = \"../Cargo.toml\"] mod unsupported;");
        let problems = super::explicit_module_source_problems(&file, "xtask/src/unsafe_locations.rs", &skipped, &scanned);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("../Cargo.toml"));
        let escaped = parse_sources("#[path = \"../../../../outside.rs\"] mod outside;");
        assert_eq!(super::explicit_module_source_problems(&file, "xtask/src/unsafe_locations.rs", &escaped, &scanned).len(), 1);
    }

    #[test]
    fn rejects_explicit_module_sources_inside_inline_modules() {
        let problems = check_source("crates/clap-host/src/lib.rs", "mod inline { #[path = \"child.rs\"] mod child; }");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("ambiguous base directory"));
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
    fn rejects_ffi_path_redirects_outside_the_reviewed_tree() {
        let source = "#[path = \"ffi/window/host.rs\"] mod host; #[path = \"../isolated.rs\"] mod escaped;";
        let root = check_source("crates/vst3-host/src/ffi.rs", source);
        let nested = check_source("crates/vst3-host/src/ffi/window/mod.rs", "#[path = \"../../isolated.rs\"] mod escaped;");
        let nested_sibling = check_source("crates/vst3-host/src/ffi/window/mod.rs", "#[path = \"../helpers.rs\"] mod helpers;");
        let au = check_source("crates/au-host/src/ffi.rs", "#[path = \"ffi/helper.rs\"] mod helper;");
        assert_eq!(root.len(), 1);
        assert_eq!(nested.len(), 1);
        assert!(nested_sibling.is_empty());
        assert_eq!(au.len(), 1);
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
    fn accepts_the_six_existing_statement_exceptions_from_main() {
        let clap = check_source("crates/clap-host/src/isolated.rs", include_str!("../../crates/clap-host/src/isolated.rs"));
        let vst3 = check_source("crates/vst3-host/src/isolated.rs", include_str!("../../crates/vst3-host/src/isolated.rs"));
        assert!(clap.is_empty(), "{clap:?}");
        assert!(vst3.is_empty(), "{vst3:?}");
    }

    #[test]
    fn rejects_an_unlisted_sibling_statement_in_an_allowed_function() {
        let source = "#[cfg(unix)] fn wait_readable() { #[allow(unsafe_code)] let n = unsafe { libc::poll(&mut p, 1, ms) }; #[allow(unsafe_code)] let extra = unsafe { libc::write(fd, buf, len) }; }";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("wait_readable"));
    }

    #[test]
    fn recognizes_macro_token_attributes_without_scanning_literal_text() {
        let source = r##"
            macro_rules! unlisted {
                () => { #[allow(unsafe_code)] fn added() {} };
            }
            macro_rules! inner_unlisted {
                () => { #![allow(unsafe_code)] const ADDED: () = (); };
            }
            macro_rules! documentation {
                () => { "#[allow(unsafe_code)]" };
            }
        "##;
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 2);
        assert!(problems[0].contains("macro token stream"));
        assert!(check_source("crates/clap-host/src/ffi.rs", source).is_empty());
    }

    #[test]
    fn rejects_included_source_inputs_only_in_crates_with_local_unsafe_exceptions() {
        for file in [
            "crates/au-host/src/lib.rs",
            "crates/au-host/src/ffi.rs",
            "crates/clap-host/src/isolated.rs",
            "crates/clap-host/src/ffi.rs",
            "crates/vst3-host/src/isolated.rs",
            "crates/vst3-host/src/ffi.rs",
        ] {
            let problems = check_source(file, "include!(\"generated.inc\");");
            assert_eq!(problems.len(), 1, "{file}: {problems:?}");
            assert!(problems[0].contains("include!"));
        }

        let ui_generated = check_source("crates/ui-egui/src/credits.rs", "include!(concat!(env!(\"OUT_DIR\"), \"/credits.rs\"));");
        assert!(ui_generated.is_empty(), "{ui_generated:?}");

        let non_source_inputs =
            check_source("crates/clap-host/src/isolated.rs", "plain_macro!(); include_str!(\"text.txt\"); include_bytes!(\"image.bin\");");
        assert!(non_source_inputs.is_empty(), "{non_source_inputs:?}");
    }

    #[test]
    fn rejects_include_macro_tokens_in_macro_definitions_without_reading_payloads() {
        let source = "macro_rules! generated_source { () => { include!(\"generated.inc\") }; }";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("include!"));

        let benign = check_source("crates/clap-host/src/isolated.rs", "macro_rules! ordinary { () => { plain_macro!() }; }");
        assert!(benign.is_empty(), "{benign:?}");
    }

    #[test]
    fn applies_ffi_file_scope_to_inner_and_top_level_impl_attributes_only_in_allowed_files() {
        let allowed = check_source("crates/clap-host/src/ffi.rs", "#![allow(unsafe_code)]\n#[allow(unsafe_code)] impl Host {} ");
        let rejected = check_source("crates/clap-host/src/lib.rs", "#![allow(unsafe_code)]\n#[allow(unsafe_code)] impl Host {} ");
        assert!(allowed.is_empty());
        assert_eq!(rejected.len(), 2);
    }

    #[test]
    fn rejects_an_unlisted_operation_in_the_approved_statement_context() {
        let source = "#[cfg(unix)] fn wait_readable() { #[allow(unsafe_code)] let n = unsafe { libc::write(fd, buf, len) }; }";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn rejects_an_extra_operation_in_the_approved_unsafe_block() {
        let source =
            "#[cfg(unix)] fn wait_readable() { #[allow(unsafe_code)] let n = unsafe { libc::poll(&mut p, 1, ms); libc::write(fd, buf, len) }; }";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn rejects_a_nested_unsafe_operation_inside_an_approved_call_argument() {
        let source = "#[cfg(unix)] fn wait_readable() { #[allow(unsafe_code)] let n = unsafe { libc::poll({ unsafe { libc::write(fd, buf, len) }; &mut p }, 1, ms) }; }";
        let problems = check_source("crates/clap-host/src/isolated.rs", source);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn rejects_audio_unit_ffi_subdirectory_but_allows_clap_ffi_tree() {
        let au = check_source("crates/au-host/src/ffi/nested.rs", "#[allow(unsafe_code)] fn helper() {}");
        let clap = check_source("crates/clap-host/src/ffi/nested.rs", "#[allow(unsafe_code)] fn helper() {}");
        assert_eq!(au.len(), 1);
        assert!(clap.is_empty());
    }
}
