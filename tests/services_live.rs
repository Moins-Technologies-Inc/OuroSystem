//! Owner-run read-only live parity check for `CORE-012g` Slice 1 (`#[ignore]`).

#![cfg(feature = "services")]

use std::collections::BTreeMap;
use std::process::Command;

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_runtime::{AppInfo, AppKind, Exec};
use ouro_system::services::{Scope, UnitFilter, UnitType};
use ouro_system::{Buses, System, SystemConfig};

fn live_exec() -> &'static Exec {
    static EXEC: std::sync::OnceLock<Exec> = std::sync::OnceLock::new();
    EXEC.get_or_init(|| {
        let rt = ouro_runtime::init(AppInfo {
            name: "ouro-system-services-live",
            version: "0.1.0",
            kind: AppKind::Cli,
        })
        .expect("init runtime");
        let exec = ouro_runtime::exec().expect("exec");
        std::mem::forget(rt);
        exec
    })
}

#[test]
#[ignore = "owner-run live systemd parity check (CORE-012g)"]
fn live_services_parity() {
    let exec = live_exec();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::System, &ipc),
        session: Bus::lazy(exec, BusKind::Session, &ipc),
    };
    let sys = System::open(exec, buses, &SystemConfig::default());
    let svc = sys.services().expect("services backend enabled");

    let listed = svc
        .list(
            Scope::System,
            &UnitFilter {
                types: vec![UnitType::Service],
                states: Vec::new(),
                pattern: None,
            },
        )
        .expect("list system services");

    let out = Command::new("/usr/bin/systemctl")
        .args([
            "list-units",
            "--type=service",
            "--all",
            "--output=json",
            "--no-pager",
            "--plain",
        ])
        .output()
        .expect("run systemctl list-units");
    assert!(out.status.success(), "systemctl list-units failed");
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(&out.stdout).expect("parse systemctl JSON");

    let by_name: BTreeMap<&str, &ouro_system::services::UnitSummary> =
        listed.iter().map(|u| (u.name.as_ref(), u)).collect();
    for row in &rows {
        let unit = row["unit"].as_str().unwrap_or("");
        if unit.ends_with(".service") {
            assert!(
                by_name.contains_key(unit),
                "systemctl unit {unit} missing from Services::list"
            );
        }
    }
    println!(
        "live_services_parity ok: listed={} systemctl_units={}",
        listed.len(),
        rows.len()
    );
}
