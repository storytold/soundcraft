//! Enforce immutable GitHub Actions `uses:` references, with the shared Craft exception explicit.
//!
//! A branch or tag can move after review, so every external action or reusable workflow normally
//! names a full commit SHA. `storytold/craft-common-actions` at `@main` is the org's reviewed
//! exception: shared CI fixes are intended to reach every Craft app without one pin-bump PR per
//! app (storytold/craft-common-actions#6). This check keeps that exception visible and rejects
//! new mutable refs outside it.

use std::fs;

use super::root;

const WORKFLOW_DIR: &str = ".github/workflows";

struct AllowedMutable {
    repo: &'static str,
    reference: &'static str,
    reason: &'static str,
}

const ALLOWED_MUTABLE: &[AllowedMutable] = &[AllowedMutable {
    repo: "storytold/craft-common-actions",
    reference: "main",
    reason: "shared Craft CI intentionally tracks main (craft-common-actions#6; soundcraft#881)",
}];

impl AllowedMutable {
    fn matches(&self, target: &str, reference: &str) -> bool {
        self.reference == reference && repo_of(target) == Some(self.repo)
    }
}

#[derive(Default)]
struct Scan {
    checked: usize,
    exceptions: Vec<String>,
    violations: Vec<String>,
}

impl Scan {
    fn merge(&mut self, other: Scan) {
        self.checked += other.checked;
        self.exceptions.extend(other.exceptions);
        self.violations.extend(other.violations);
    }
}

pub fn check() -> Result<(), String> {
    let root = root();
    let dir = root.join(WORKFLOW_DIR);
    let entries = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext == "yml" || ext == "yaml") {
            files.push(path);
        }
    }
    files.sort();

    let mut scan = Scan::default();
    for path in &files {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        scan.merge(scan_source(&name, &text));
    }

    println!("workflows: checked {} `uses:` refs in {} files", scan.checked, files.len());
    if !scan.exceptions.is_empty() {
        println!("workflows: {} reviewed mutable refs:", scan.exceptions.len());
        for exception in &scan.exceptions {
            println!("  - {exception}");
        }
    }
    if scan.violations.is_empty() {
        println!("workflows: ok");
        Ok(())
    } else {
        Err(format!("{} unapproved mutable `uses:` refs:\n  {}", scan.violations.len(), scan.violations.join("\n  ")))
    }
}

fn scan_source(file: &str, source: &str) -> Scan {
    let mut scan = Scan::default();
    for (index, line) in source.lines().enumerate() {
        let Some(uses) = uses_value(line) else { continue };
        scan.checked += 1;
        if uses.starts_with("./") {
            continue;
        }
        let line_number = index + 1;
        let Some((target, reference)) = uses.rsplit_once('@') else {
            scan.violations.push(format!("{file}:{line_number}: `{uses}` names no `@ref`"));
            continue;
        };
        if immutable_reference(reference) {
            continue;
        }
        if let Some(allowed) = ALLOWED_MUTABLE.iter().find(|allowed| allowed.matches(target, reference)) {
            scan.exceptions.push(format!("{file}:{line_number}: {target}@{reference} ({})", allowed.reason));
        } else {
            scan.violations.push(format!(
                "{file}:{line_number}: `{uses}` is mutable; use a full commit SHA or immutable Docker digest, or record a reviewed exception"
            ));
        }
    }
    scan
}

/// The value of a one-line YAML `uses:` entry, without a list marker, quotes or trailing comment.
fn uses_value(line: &str) -> Option<&str> {
    let rest = line.trim_start();
    let rest = rest.strip_prefix('-').map_or(rest, str::trim_start);
    let rest = rest.strip_prefix("uses:")?.trim();
    if rest.starts_with('#') {
        return None;
    }
    let token = rest.split_whitespace().next()?;
    let value = token.trim_matches(|c| c == '"' || c == '\'');
    if value.is_empty() { None } else { Some(value) }
}

/// `owner/repo` from `owner/repo/path`.
fn repo_of(target: &str) -> Option<&str> {
    let mut parts = target.splitn(3, '/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(&target[..owner.len() + 1 + repo.len()])
}

fn commit_sha(reference: &str) -> bool {
    reference.len() == 40 && reference.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A full commit SHA or a Docker `sha256:` digest. Tags and branches are mutable.
fn immutable_reference(reference: &str) -> bool {
    commit_sha(reference)
        || reference.strip_prefix("sha256:").is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn reads_plain_quoted_and_listed_uses_lines() {
        assert_eq!(uses_value("    uses: actions/checkout@v4"), Some("actions/checkout@v4"));
        assert_eq!(uses_value("      - uses: \"actions/checkout@v4\" # latest"), Some("actions/checkout@v4"));
        assert_eq!(uses_value("    uses: 'actions/checkout@v4'"), Some("actions/checkout@v4"));
        assert_eq!(uses_value("    # uses: actions/checkout@v4"), None);
        assert_eq!(uses_value("    uses: # none"), None);
        assert_eq!(uses_value("      - name: checkout"), None);
    }

    #[test]
    fn immutable_refs_are_full_shas_or_digests() {
        assert!(immutable_reference(SHA));
        assert!(immutable_reference(&format!("sha256:{}", "a".repeat(64))));
        assert!(!immutable_reference("main"));
        assert!(!immutable_reference("v4"));
        assert!(!immutable_reference("sha256:latest"));
    }

    #[test]
    fn owner_repo_comes_from_the_first_two_path_parts() {
        assert_eq!(repo_of("storytold/craft-common-actions/actions/foo"), Some("storytold/craft-common-actions"));
        assert_eq!(repo_of("actions/checkout"), Some("actions/checkout"));
        assert_eq!(repo_of("actions"), None);
        assert_eq!(repo_of("/actions"), None);
        assert_eq!(repo_of("actions/"), None);
    }

    #[test]
    fn shared_craft_main_is_the_only_reviewed_mutable_exception() {
        let scan = scan_source("release.yml", "jobs:\n  release:\n    uses: storytold/craft-common-actions/.github/workflows/release.yml@main\n");
        assert_eq!(scan.violations, Vec::<String>::new());
        assert_eq!(scan.exceptions.len(), 1);

        let scan = scan_source("ci.yml", "steps:\n  - uses: actions/checkout@v4\n");
        assert_eq!(scan.violations.len(), 1);
        assert!(scan.violations[0].contains("mutable"));
    }

    #[test]
    fn local_actions_and_sha_refs_pass() {
        let source = format!("steps:\n  - uses: ./actions/local\n  - uses: actions/checkout@{SHA}\n");
        let scan = scan_source("ci.yml", &source);
        assert_eq!(scan.checked, 2);
        assert_eq!(scan.violations, Vec::<String>::new());
    }

    #[test]
    fn a_refless_external_action_is_a_violation() {
        let scan = scan_source("ci.yml", "steps:\n  - uses: actions/checkout\n");
        assert_eq!(scan.violations.len(), 1);
        assert!(scan.violations[0].contains("names no `@ref`"));
    }
}
