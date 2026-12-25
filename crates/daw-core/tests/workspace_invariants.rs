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

/// The first literal colour, size, weight or icon in a line of code.
fn literal_style(line: &str) -> Option<&str> {
    let code = line.split("//").next().unwrap_or("");
    let number = |s: &str| {
        let s = s.trim_start().trim_start_matches('-');
        let end = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
        s[..end].parse::<f32>().ok()
    };
    // Zero is not a choice, and neither is the fraction or the whole of something.
    let sized = [
        "px(", ".opacity(", ".width(", ".height(", ".label_size(", ".font_size(",
        ".line_height(", ".channel_width(",
    ];
    for call in sized {
        for (at, _) in code.match_indices(call) {
            let is_whole_name = call.starts_with('.')
                || !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.');
            // How far a line of the mouse wheel scrolls is not a matter of looks.
            let is_scrolling = code[..at].ends_with("pixel_delta(");
            if is_whole_name
                && !is_scrolling
                && number(&code[at + call.len()..]).is_some_and(|n| n != 0.0)
            {
                return Some(&code[at..]);
            }
        }
    }
    for (at, _) in code.match_indices("tint(") {
        if let Some((_, alpha)) = code[at..].rsplit_once(", ") {
            if alpha.starts_with(|c: char| c.is_ascii_digit()) {
                return Some(&code[at..]);
            }
        }
    }
    for (at, _) in code.match_indices("0x") {
        let digits = code[at + 2..].chars().take_while(char::is_ascii_hexdigit).count();
        if digits == 6 || digits == 8 {
            return Some(&code[at..]);
        }
    }
    // Sizes of the kit, which do not follow the theme: `.gap_2()`, `.border_1()`, `.text_sm()`.
    let kit = [
        ".gap_", ".p_", ".px_", ".py_", ".pt_", ".pb_", ".pl_", ".pr_", ".m_", ".mx_", ".my_",
        ".mt_", ".mb_", ".ml_", ".mr_", ".w_", ".h_", ".size_", ".rounded_", ".text_", ".border_",
    ];
    for helper in kit {
        for (at, _) in code.match_indices(helper) {
            let Some((size, _)) = code[at + helper.len()..].split_once("()") else { continue };
            let size = size.trim_start_matches(|c| "xytblr".contains(c)).trim_start_matches('_');
            if size.starts_with(|c| ('1'..='9').contains(&c))
                || ["xs", "sm", "md", "lg", "xl"].contains(&size)
            {
                return Some(&code[at..]);
            }
        }
    }
    if let Some(at) = code.find("FontWeight::") {
        return Some(&code[at..]);
    }
    // Within other text, `×`, `−` and the like are ordinary characters.
    code.split('"').skip(1).step_by(2).find(|text| {
        text.contains(|c| "▶◀▼▲▾▸■●○✓".contains(c))
            || !text.is_empty() && text.chars().all(|c| "×−‖→┄".contains(c))
    })
}

#[test]
fn literal_styles_are_found() {
    for line in [
        ".w(px(12.0))", ".top(px(-2.0))", "rgb(0xFF8800)", ".border_1()", ".gap_x_2()",
        ".rounded_md()", ".rounded_t_lg()", ".opacity(0.4)", "tint(p.accent, 0.2)",
        ".font_weight(FontWeight::BOLD)", ".child(\"▶\")", ".height(18.0)",
        "format!(\"● {name} Rec\")", ".child(\"×\")",
    ] {
        assert!(literal_style(line).is_some(), "{line}");
    }
    for line in [
        ".w(px(t.space.s4))", ".left(px(0.0))", ".top_0()", ".size_full()", ".border_color(c)",
        ".text_color(rgb(p.accent))", "tint(p.accent, t.opacity.marquee)", "// px(4.0)",
        "ev.delta.pixel_delta(px(20.0))", "let max_px(8.0)", "\"×2\"", "\"Transpose −1 Octave\"",
    ] {
        assert_eq!(literal_style(line), None, "{line}");
    }
}

#[test]
fn daw_views_have_no_literal_styles() {
    let root = workspace_root();
    let mut rs_files = Vec::new();
    collect_rs_files(&root.join("crates/daw-ui/src"), &mut rs_files);
    collect_rs_files(&root.join("apps/daw/src"), &mut rs_files);

    let mut hits = Vec::new();
    for file in rs_files {
        let rel = file.strip_prefix(&root).unwrap();
        let is_test = ["tests.rs", "test_support.rs"].iter().any(|name| rel.ends_with(name));
        if is_test || rel.starts_with("crates/daw-ui/src/theme") {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        let mut lines = text.lines().enumerate().peekable();
        while let Some((idx, line)) = lines.next() {
            // Tests are in a module at the end.
            let next = lines.peek().map_or("", |(_, next)| next);
            if line == "#[cfg(test)]" && next.starts_with("mod ") && next.ends_with('{') {
                break;
            }
            if let Some(found) = literal_style(line) {
                hits.push(format!("{}:{}: {}", rel.display(), idx + 1, found.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "Take colours, sizes and icons from `daw_ui::theme()`, and add what is missing there:\n{}",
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
