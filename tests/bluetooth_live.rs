//! Owner-run read-only live check for `CORE-012b` Slice 1 (`#[ignore]`).

#![cfg(feature = "bluetooth")]

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_runtime::{AppInfo, AppKind, Exec};
use ouro_system::text::hash_identifier;
use ouro_system::{Buses, System, SystemConfig};

fn live_exec() -> &'static Exec {
    static EXEC: std::sync::OnceLock<Exec> = std::sync::OnceLock::new();
    EXEC.get_or_init(|| {
        let rt = ouro_runtime::init(AppInfo {
            name: "ouro-system-bluetooth-live",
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
#[ignore = "owner-run live hardware check (CORE-012b)"]
fn live_bluetooth_snapshot() {
    let exec = live_exec();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::System, &ipc),
        session: Bus::lazy(exec, BusKind::Session, &ipc),
    };
    let sys = System::open(exec, buses, &SystemConfig::default());
    let bt = sys.bluetooth().expect("bluetooth backend enabled");
    let snap = bt.snapshot().expect("bluetooth snapshot");
    println!("adapters={}", snap.adapters.len());
    for a in &snap.adapters {
        println!(
            "  adapter={} powered={} state={:?} discovering={}",
            a.id.as_str(),
            a.powered,
            a.power_state,
            a.discovering
        );
    }
    println!("devices={}", snap.devices.len());
    for d in &snap.devices {
        // Redacted: never print plain MAC addresses or aliases.
        println!(
            "  dev={} alias={} icon={:?} paired={} connected={} audio={} battery={:?}",
            hash_identifier(d.id.as_str()),
            hash_identifier(&d.alias),
            d.icon,
            d.paired,
            d.connected,
            d.audio,
            d.battery
        );
    }
}
