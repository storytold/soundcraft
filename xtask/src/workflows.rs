//! Enforce immutable GitHub Actions `uses:` references, with the shared Craft exception explicit.
//!
//! A branch or tag can move after review, so every external action or reusable workflow normally
//! names a full commit SHA. `storytold/craft-common-actions` at `@main` is the org's reviewed
//! exception: shared CI fixes are intended to reach every Craft app without one pin-bump PR per
//! app (storytold/craft-common-actions#6). This check keeps that exception visible and rejects
//! new mutable refs outside it.

use std::fs;

use saphyr::{AnnotatedMapping, AnnotatedSequence, LoadableYamlNode, MarkedYaml, Scalar, YamlData};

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
    let docs = match MarkedYaml::load_from_str(source) {
        Ok(docs) => docs,
        Err(error) => {
            scan.violations.push(format!("{file}: workflow YAML does not parse: {error}"));
            return scan;
        }
    };
    if docs.len() != 1 {
        scan.violations.push(format!("{file}: workflow must contain exactly one YAML document"));
        return scan;
    }
    let Some(root) = mapping(&docs[0]) else { return scan };
    let Some(jobs) = mapping_value(root, "jobs").and_then(mapping) else { return scan };

    for (_, job) in jobs {
        let Some(job) = mapping(job) else { continue };
        reject_merge_keys(&mut scan, file, job);
        if let Some(uses) = mapping_value(job, "uses") {
            scan_uses(&mut scan, file, uses);
        }
        let Some(steps) = mapping_value(job, "steps").and_then(sequence) else { continue };
        for step in steps {
            if let Some(step) = mapping(step) {
                reject_merge_keys(&mut scan, file, step);
                if let Some(uses) = mapping_value(step, "uses") {
                    scan_uses(&mut scan, file, uses);
                }
            }
        }
    }
    scan
}

fn reject_merge_keys<'input>(scan: &mut Scan, file: &str, mapping: &AnnotatedMapping<'input, MarkedYaml<'input>>) {
    if let Some((key, _)) = mapping.iter().find(|(key, _)| scalar_text(key) == Some("<<")) {
        scan.violations.push(format!("{}:{}: YAML merge keys are unsupported in GitHub Actions jobs and steps", file, key.span.start.line()));
    }
}

fn scan_uses(scan: &mut Scan, file: &str, node: &MarkedYaml<'_>) {
    scan.checked += 1;
    let line = node.span.start.line();
    let Some(uses) = scalar_text(node) else {
        scan.violations.push(format!("{file}:{line}: `uses` must be a scalar action or reusable-workflow reference"));
        return;
    };
    if uses.starts_with("./") {
        // Local actions are reviewed with this repository and have no external ref.
    } else if let Some((target, reference)) = uses.rsplit_once('@') {
        if immutable_reference(target, reference) {
            // Pinned.
        } else if let Some(allowed) = ALLOWED_MUTABLE.iter().find(|allowed| allowed.matches(target, reference)) {
            scan.exceptions.push(format!("{file}:{line}: {target}@{reference} ({})", allowed.reason));
        } else {
            scan.violations.push(format!(
                "{file}:{line}: `{uses}` is mutable; use a full commit SHA or immutable Docker digest, or record a reviewed exception"
            ));
        }
    } else {
        scan.violations.push(format!("{file}:{line}: `{uses}` names no `@ref`"));
    }
}

fn mapping<'a, 'input>(node: &'a MarkedYaml<'input>) -> Option<&'a AnnotatedMapping<'input, MarkedYaml<'input>>> {
    match &node.data {
        YamlData::Mapping(mapping) => Some(mapping),
        YamlData::Tagged(_, node) => mapping(node),
        _ => None,
    }
}

fn sequence<'a, 'input>(node: &'a MarkedYaml<'input>) -> Option<&'a AnnotatedSequence<MarkedYaml<'input>>> {
    match &node.data {
        YamlData::Sequence(sequence) => Some(sequence),
        YamlData::Tagged(_, node) => sequence(node),
        _ => None,
    }
}

fn mapping_value<'a, 'input>(mapping: &'a AnnotatedMapping<'input, MarkedYaml<'input>>, key: &str) -> Option<&'a MarkedYaml<'input>> {
    mapping.iter().find_map(|(candidate, value)| (scalar_text(candidate) == Some(key)).then_some(value))
}

fn scalar_text<'a, 'input>(node: &'a MarkedYaml<'input>) -> Option<&'a str> {
    match &node.data {
        YamlData::Value(Scalar::String(value)) => Some(value.as_ref()),
        YamlData::Representation(value, ..) => Some(value.as_ref()),
        YamlData::Tagged(_, node) => scalar_text(node),
        _ => None,
    }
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

/// A full commit SHA, or (for a Docker target only) a `sha256:` digest. Tags and branches
/// are mutable; a digest pins a Docker image but is not a Git ref.
fn immutable_reference(target: &str, reference: &str) -> bool {
    commit_sha(reference)
        || (target.starts_with("docker://")
            && reference.strip_prefix("sha256:").is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn valid_yaml_spellings_of_uses_are_all_read() {
        for source in [
            "jobs:\n  build:\n    uses: org/repo/.github/workflows/ci.yml@main\n",
            "jobs:\n  build:\n    \"uses\": org/repo/.github/workflows/ci.yml@main\n",
            "jobs:\n  build: {uses: org/repo/.github/workflows/ci.yml@main}\n",
            "jobs:\n  build:\n    uses: >-\n      org/repo/.github/workflows/ci.yml@main\n",
            "jobs:\n  build:\n    steps:\n      - {uses: actions/checkout@v4}\n",
        ] {
            let scan = scan_source("ci.yml", source);
            assert_eq!(scan.checked, 1, "uses was not read: {source}");
            assert_eq!(scan.violations.len(), 1, "the mutable ref was not rejected: {source}");
        }
    }

    #[test]
    fn escaped_quoted_keys_are_read_as_the_key_yaml_decodes() {
        let scan = scan_source("ci.yml", "jobs:\n  build:\n    \"u\\u0073es\": org/repo/.github/workflows/ci.yml@main\n");
        assert_eq!(scan.checked, 1);
        assert_eq!(scan.violations.len(), 1);
    }

    #[test]
    fn an_input_named_uses_is_not_an_action_reference() {
        let scan = scan_source(
            "ci.yml",
            "jobs:\n  build:\n    steps:\n      - uses: actions/checkout@0123456789abcdef0123456789abcdef01234567\n        with: {uses: input}\n",
        );
        assert_eq!(scan.checked, 1);
        assert_eq!(scan.violations, Vec::<String>::new());
    }

    #[test]
    fn immutable_refs_are_full_shas_or_docker_digests() {
        assert!(immutable_reference("actions/checkout", SHA));
        assert!(immutable_reference("docker://alpine", &format!("sha256:{}", "a".repeat(64))));
        assert!(!immutable_reference("actions/checkout", "main"));
        assert!(!immutable_reference("actions/checkout", "v4"));
        assert!(!immutable_reference("actions/checkout", &format!("sha256:{}", "a".repeat(64))));
        assert!(!immutable_reference("docker://alpine", "sha256:latest"));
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

        let scan = scan_source("ci.yml", "jobs:\n  build:\n    steps:\n      - uses: actions/checkout@v4\n");
        assert_eq!(scan.violations.len(), 1);
        assert!(scan.violations[0].contains("mutable"));
    }

    #[test]
    fn local_actions_and_sha_refs_pass() {
        let source = format!("jobs:\n  build:\n    steps:\n      - uses: ./actions/local\n      - uses: actions/checkout@{SHA}\n");
        let scan = scan_source("ci.yml", &source);
        assert_eq!(scan.checked, 2);
        assert_eq!(scan.violations, Vec::<String>::new());
    }

    #[test]
    fn a_refless_or_non_scalar_use_is_a_violation() {
        for source in
            ["jobs:\n  build:\n    steps:\n      - uses: actions/checkout\n", "jobs:\n  build:\n    steps:\n      - uses: [actions/checkout@v4]\n"]
        {
            let scan = scan_source("ci.yml", source);
            assert_eq!(scan.violations.len(), 1);
        }
    }

    #[test]
    fn aliased_job_steps_are_read_where_they_are_used() {
        let scan = scan_source(
            "ci.yml",
            "jobs:
  build: &build
    steps:
      - uses: actions/checkout@v4
  again: *build
",
        );
        assert_eq!(scan.checked, 2);
        assert_eq!(scan.violations.len(), 2);
    }

    #[test]
    fn standard_yaml_tags_do_not_hide_a_reference() {
        let scan = scan_source(
            "ci.yml",
            "jobs:
  build:
    steps:
      - uses: !!str actions/checkout@v4
",
        );
        assert_eq!(scan.checked, 1);
        assert_eq!(scan.violations.len(), 1);
        assert!(scan.violations[0].contains("mutable"));
    }

    #[test]
    fn merge_keys_fail_closed_even_though_github_rejects_them() {
        let scan = scan_source(
            "ci.yml",
            "base: &base
  uses: org/repo/.github/workflows/ci.yml@main
jobs:
  build:
    <<: *base
",
        );
        assert!(scan.violations.iter().any(|violation| violation.contains("merge keys")));
    }

    #[test]
    fn unparsable_workflow_yaml_fails_closed() {
        let scan = scan_source("ci.yml", "jobs:\n  build: [unclosed\n");
        assert_eq!(scan.violations.len(), 1);
        assert!(scan.violations[0].contains("does not parse"));
    }

    #[test]
    fn block_scalar_contents_are_not_action_references() {
        let scan = scan_source("ci.yml", "jobs:\n  build:\n    steps:\n      - run: |\n          uses: actions/checkout@v4\n");
        assert_eq!(scan.checked, 0);
        assert_eq!(scan.violations, Vec::<String>::new());
    }
}
