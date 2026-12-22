//! Workspace-wide architecture, dependency, and UI-performance invariant tests.
//!
//! These executable checks replace unstructured prose rules in `AGENTS.md` files
//! so violations fail `cargo test --workspace` automatically.

use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn read_workspace_file(rel: &str) -> String {
    let path = workspace_root().join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

fn member_manifests() -> Vec<String> {
    let root = read_workspace_file("Cargo.toml");
    let mut members = Vec::new();
    let mut in_members = false;
    for line in root.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("members = [") {
            in_members = true;
            continue;
        }
        if in_members {
            if trimmed.starts_with(']') {
                break;
            }
            if let Some(start) = trimmed.find('"') {
                if let Some(end) = trimmed[start + 1..].find('"') {
                    members.push(trimmed[start + 1..start + 1 + end].to_string());
                }
            }
        }
    }
    assert!(!members.is_empty(), "expected workspace members in root Cargo.toml");
    members
}

/// Extract dependency names declared in `[dependencies]`, `[dev-dependencies]`,
/// `[build-dependencies]`, and target-specific dependency tables of a Cargo.toml.
fn parse_manifest_deps(toml_text: &str) -> Vec<(String, String)> {
    let mut deps = Vec::new();
    let mut in_dep_section = false;
    for raw_line in toml_text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_dep_section = line == "[dependencies]"
                || line == "[dev-dependencies]"
                || line == "[build-dependencies]"
                || line.ends_with(".dependencies]")
                || line.ends_with(".dev-dependencies]")
                || line.ends_with(".build-dependencies]");
            continue;
        }
        if !in_dep_section {
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=') {
            let name = lhs.trim().trim_end_matches(".workspace").to_string();
            deps.push((name, rhs.trim().to_string()));
        }
    }
    deps
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn centralized_workspace_dependencies() {
    let mut violations = Vec::new();
    for member in member_manifests() {
        let manifest_path = format!("{member}/Cargo.toml");
        let text = read_workspace_file(&manifest_path);
        let mut in_dep_section = false;
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_dep_section = line == "[dependencies]"
                    || line == "[dev-dependencies]"
                    || line == "[build-dependencies]"
                    || line.ends_with(".dependencies]")
                    || line.ends_with(".dev-dependencies]")
                    || line.ends_with(".build-dependencies]");
                continue;
            }
            if !in_dep_section {
                continue;
            }
            if let Some((lhs, rhs)) = line.split_once('=') {
                let uses_workspace = lhs.trim().ends_with(".workspace")
                    || rhs.contains("workspace = true");
                if !uses_workspace {
                    violations.push(format!("{manifest_path}: {line}"));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "All member dependencies must be pinned in root [workspace.dependencies] via `.workspace = true`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_software_rasterizer_in_plugin_ui_stack() {
    let root = read_workspace_file("Cargo.toml");

    // Extract the `nice-plug-iced = { ... }` declaration block from root Cargo.toml.
    let start = root
        .find("nice-plug-iced = {")
        .expect("nice-plug-iced must be declared in root [workspace.dependencies]");
    let block = &root[start..];
    let end = block.find('}').expect("unclosed nice-plug-iced table");
    let iced_decl = &block[..=end];

    assert!(
        iced_decl.contains("default-features = false"),
        "nice-plug-iced must set default-features = false to keep tiny-skia out"
    );
    assert!(
        iced_decl.contains("\"wgpu\""),
        "nice-plug-iced must enable wgpu"
    );
    assert!(
        !iced_decl.contains("tiny-skia") && !iced_decl.contains("\"svg\""),
        "nice-plug-iced must never enable tiny-skia or svg/resvg"
    );

    for manifest in [
        "crates/ui/Cargo.toml",
        "apps/sonomori/Cargo.toml",
        "apps/arpeggiator/Cargo.toml",
        "apps/storybook/Cargo.toml",
    ] {
        let deps = parse_manifest_deps(&read_workspace_file(manifest));
        for (name, _) in deps {
            assert!(
                name != "tiny-skia" && name != "resvg",
                "{manifest} must not depend on software rasterizer `{name}`"
            );
        }
    }
}

#[test]
fn no_appkit_or_objc_in_apps() {
    let forbidden_crates = [
        "objc2",
        "objc2-app-kit",
        "objc2-quartz-core",
        "objc2-foundation",
        "objc2-core-graphics",
        "objc2-core-foundation",
        "block2",
    ];
    for member in member_manifests() {
        if !member.starts_with("apps/") {
            continue;
        }
        let manifest_path = format!("{member}/Cargo.toml");
        for (dep, _) in parse_manifest_deps(&read_workspace_file(&manifest_path)) {
            assert!(
                !forbidden_crates.contains(&dep.as_str()),
                "{manifest_path} must not depend on OS/AppKit crate `{dep}` (keep OS code in crates/ui or crates/daw-host)"
            );
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&workspace_root().join(&member).join("src"), &mut rs_files);
        for file in rs_files {
            let text = fs::read_to_string(&file).unwrap();
            assert!(
                !text.contains("objc2::") && !text.contains("objc2_app_kit") && !text.contains("objc2_quartz_core"),
                "{} must not import objc2/AppKit directly",
                file.display()
            );
        }
    }
}

#[test]
fn strict_crate_dependency_boundaries() {
    let deps_of = |member: &str| -> Vec<String> {
        parse_manifest_deps(&read_workspace_file(&format!("{member}/Cargo.toml")))
            .into_iter()
            .map(|(n, _)| n)
            .collect()
    };

    // 1. crates/ui has zero coupling to any app or DAW crate.
    for dep in deps_of("crates/ui") {
        assert!(
            !dep.starts_with("daw")
                && dep != "gpui-kit"
                && dep != "sonomori"
                && dep != "arpeggiator"
                && dep != "storybook",
            "crates/ui must not depend on `{dep}`"
        );
    }

    // 2. crates/daw-core has zero UI, OS, plugin-host, or audio-backend deps.
    let forbidden_core = [
        "gpui-kit",
        "cpal",
        "midir",
        "objc2",
        "objc2-app-kit",
        "objc2-quartz-core",
        "vst3-host",
        "clack-host",
        "truce-rack",
        "nice-plug",
        "nice-plug-iced",
        "ui",
        "daw-engine",
        "daw-host",
        "daw-ui",
    ];
    for dep in deps_of("crates/daw-core") {
        assert!(
            !forbidden_core.contains(&dep.as_str()),
            "crates/daw-core must stay pure domain model; forbidden dep `{dep}`"
        );
    }

    // 3. crates/daw-ui depends only on daw-core among workspace crates.
    let forbidden_daw_ui = [
        "daw-engine",
        "daw-host",
        "daw",
        "ui",
        "nice-plug",
        "nice-plug-iced",
        "cpal",
        "midir",
    ];
    for dep in deps_of("crates/daw-ui") {
        assert!(
            !forbidden_daw_ui.contains(&dep.as_str()),
            "crates/daw-ui must stay decoupled from `{dep}`"
        );
    }

    // 4. crates/daw-control is the agent protocol: it knows the domain model, never the app.
    for dep in deps_of("crates/daw-control") {
        assert!(
            !dep.starts_with("daw-") || dep == "daw-core",
            "crates/daw-control must not depend on `{dep}`"
        );
        assert!(dep != "gpui-kit", "crates/daw-control must stay UI-free");
    }

    // 5. UI stack separation: DAW crates never depend on iced / nice-plug / crates/ui.
    for daw_member in [
        "crates/daw-control",
        "crates/daw-core",
        "crates/daw-engine",
        "crates/daw-host",
        "crates/daw-ui",
        "apps/daw",
    ] {
        for dep in deps_of(daw_member) {
            assert!(
                dep != "ui" && dep != "nice-plug" && dep != "nice-plug-iced" && dep != "iced",
                "{daw_member} must not pull in plugin UI stack crate `{dep}`"
            );
        }
    }
}

#[test]
fn no_allocating_sort_by_key_in_daw_ui_paint() {
    let mut rs_files = Vec::new();
    collect_rs_files(&workspace_root().join("crates/daw-ui/src"), &mut rs_files);
    collect_rs_files(&workspace_root().join("apps/daw/src/ui"), &mut rs_files);

    let mut hits = Vec::new();
    for file in rs_files {
        let text = fs::read_to_string(&file).unwrap();
        for (idx, raw_line) in text.lines().enumerate() {
            let trimmed = raw_line.trim();
            if trimmed == "#[cfg(test)]" {
                break;
            }
            if trimmed.starts_with("//") {
                continue;
            }
            if raw_line.contains(".sort_by_key(") {
                hits.push(format!("{}:{}", file.display(), idx + 1));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "Use sort_unstable_by_key or counting sort instead of allocating slice::sort_by_key in DAW UI paths:\n{}",
        hits.join("\n")
    );
}

#[test]
fn ui_shell_disables_always_redraw() {
    let shell = read_workspace_file("crates/ui/src/core/shell.rs");
    assert!(
        shell.contains(".with_always_redraw(false)"),
        "crates/ui/src/core/shell.rs must keep .with_always_redraw(false) for zero-present steady playback"
    );
}

#[test]
fn daw_shell_wraps_daw_app() {
    let main_rs = read_workspace_file("apps/daw/src/main.rs");
    assert!(
        main_rs.contains("DawShell"),
        "apps/daw/src/main.rs must mount DawApp inside the cached DawShell wrapper to preserve gpui-fast splice_cached isolation"
    );
}
