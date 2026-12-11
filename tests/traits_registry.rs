//! `traits!` registry coverage, no-second-runtime, and FD1-confirm source checks (CORE-012 criteria 11, 12, 19).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use ouro_system::{TRAITS, TraitInfo};

const BACKEND_MODULES: &[(&str, bool)] = &[
    ("network", cfg!(feature = "network")),
    ("bluetooth", cfg!(feature = "bluetooth")),
    ("audio", cfg!(feature = "audio")),
    ("media", cfg!(feature = "media")),
    ("power", cfg!(feature = "power")),
    ("session", cfg!(feature = "session")),
    ("services", cfg!(feature = "services")),
    ("display", cfg!(feature = "display")),
    ("printers", cfg!(feature = "printers")),
    ("snapshots", cfg!(feature = "snapshots")),
];

#[test]
fn traits_registry_covers_every_compiled_pub_trait_in_backend_modules() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut expected: BTreeSet<(String, String)> = BTreeSet::new();

    for &(module, compiled) in BACKEND_MODULES {
        let mod_file = manifest_dir.join("src").join(module).join("mod.rs");
        let content = fs::read_to_string(&mod_file)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", mod_file.display()));

        let mut pending_cfg: Option<String> = None;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("#[cfg(") {
                pending_cfg = Some(trimmed.to_owned());
                continue;
            }
            if trimmed.starts_with("///") || trimmed.starts_with("#[") || trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("pub trait ") {
                let name = rest
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("")
                    .to_owned();
                let active = compiled && pending_cfg.as_deref().is_none_or(cfg_attr_enabled);
                if active {
                    expected.insert((module.to_owned(), name));
                }
            }
            pending_cfg = None;
        }
    }

    let actual: BTreeSet<(String, String)> = TRAITS
        .iter()
        .map(|t: &TraitInfo| (t.module.to_owned(), t.name.to_owned()))
        .collect();

    assert_eq!(
        actual, expected,
        "TRAITS constant must match every compiled `pub trait` under src/<backend>/mod.rs"
    );

    // Verify `for_each_trait!` enumerates the exact same set.
    macro_rules! collect_trait {
        ($($mod:ident :: $name:ident => $feat:literal),* $(,)?) => {
            &[$((stringify!($mod), stringify!($name))),*] as &[(&str, &str)]
        };
    }
    let macro_entries: BTreeSet<(String, String)> = ouro_system::for_each_trait!(collect_trait)
        .iter()
        .map(|&(m, n)| (m.to_owned(), n.to_owned()))
        .collect();
    assert_eq!(macro_entries, actual, "for_each_trait! must match TRAITS");
}

#[test]
fn source_checks_no_second_runtime_no_rfkill_and_fd1_confirm_boundaries() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(!files.is_empty(), "src/ must contain Rust files");

    let forbidden_everywhere = [
        "tokio::runtime",
        "tokio::spawn",
        "spawn_blocking",
        "std::thread::spawn",
        "zbus::block_on",
        "/dev/rfkill",
    ];

    for file in &files {
        let text = fs::read_to_string(file)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", file.display()));
        for token in forbidden_everywhere {
            assert!(
                !text.contains(token),
                "{} must not contain forbidden token `{token}`",
                file.display()
            );
        }

        // Criterion 19 (c): no `ouro_privileged_client` path outside confirm-only modules.
        let rel = file
            .strip_prefix(manifest_dir)
            .unwrap_or(file)
            .to_string_lossy();
        let allowed_confirm_file = rel.starts_with("src/confirm/") || rel == "src/snapshots/mod.rs";
        if !allowed_confirm_file {
            let code_only: String = text
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                !code_only.contains("ouro_privileged_client"),
                "{rel} must not reference `ouro_privileged_client` outside confirm-only modules"
            );
        }
    }

    // Criterion 19 (c): base-trait-reachable public types carry no `#[cfg(` on variants/fields.
    for (rel_path, type_names) in [
        (
            "src/error.rs",
            &["pub enum SystemError", "pub struct ConsoleCommand"][..],
        ),
        (
            "src/services/mod.rs",
            &[
                "pub enum ActionStarted",
                "pub enum ActionOutcome",
                "pub struct HelperFinished",
                "pub enum HelperOutcome",
            ][..],
        ),
        (
            "src/power/mod.rs",
            &["pub enum PlanChoice", "pub struct PowerState"][..],
        ),
    ] {
        let text = fs::read_to_string(manifest_dir.join(rel_path)).expect("read base type file");
        for decl in type_names {
            let start = text
                .find(decl)
                .unwrap_or_else(|| panic!("{decl} missing in {rel_path}"));
            let mut depth = 0usize;
            let mut seen_brace = false;
            let mut body = String::new();
            for ch in text[start..].chars() {
                body.push(ch);
                if ch == '{' {
                    depth += 1;
                    seen_brace = true;
                } else if ch == '}' {
                    depth = depth.saturating_sub(1);
                    if seen_brace && depth == 0 {
                        break;
                    }
                } else if !seen_brace && ch == ';' {
                    break;
                }
            }
            assert!(
                !body.contains("#[cfg("),
                "{decl} in {rel_path} must not have #[cfg(...)] on any variant or field"
            );
            assert!(
                !body.contains("ouro_privileged_client"),
                "{decl} in {rel_path} must not reference ouro_privileged_client"
            );
        }
    }
}

fn cfg_attr_enabled(cfg_attr: &str) -> bool {
    if cfg_attr.contains("\"mullvad\"") {
        return cfg!(feature = "mullvad");
    }
    if cfg_attr.contains("\"confirm\"") {
        return cfg!(feature = "confirm");
    }
    true
}

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}
