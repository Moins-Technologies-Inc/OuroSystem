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
fn source_checks_no_second_runtime_no_rfkill_no_privileged_client() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(!files.is_empty(), "src/ must contain Rust files");

    let forbidden_tokens = [
        "tokio::runtime",
        "tokio::spawn",
        "spawn_blocking",
        "std::thread::spawn",
        "zbus::block_on",
        "/dev/rfkill",
        "ouro_privileged_client",
    ];

    for file in files {
        let text = fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", file.display()));
        for token in forbidden_tokens {
            assert!(
                !text.contains(token),
                "{} must not contain forbidden token `{token}`",
                file.display()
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
