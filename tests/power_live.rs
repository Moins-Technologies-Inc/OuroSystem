//! Owner-run read-only live checks for `CORE-012e` Slice 1 (`#[ignore]`).

#![cfg(feature = "power")]

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_runtime::{AppInfo, AppKind, Exec};
use ouro_system::{Buses, System, SystemConfig};

fn live_exec() -> &'static Exec {
    static EXEC: std::sync::OnceLock<Exec> = std::sync::OnceLock::new();
    EXEC.get_or_init(|| {
        let rt = ouro_runtime::init(AppInfo {
            name: "ouro-system-power-live",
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
#[ignore = "owner-run live hardware check (CORE-012e)"]
fn live_plan_source() {
    let exec = live_exec();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::System, &ipc),
        session: Bus::lazy(exec, BusKind::Session, &ipc),
    };
    let sys = System::open(exec, buses, &SystemConfig::default());
    let src = sys.plan_source().expect("plan_source");
    let active = src.active_source();
    let has_bat = src.has_system_battery();
    let reading = src.current();
    println!("active_source={active:?} has_system_battery={has_bat:?} reading={reading:?}");
}

#[test]
#[ignore = "owner-run live hardware check (CORE-012e)"]
fn live_power_snapshot() {
    let exec = live_exec();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::System, &ipc),
        session: Bus::lazy(exec, BusKind::Session, &ipc),
    };
    let sys = System::open(exec, buses, &SystemConfig::default());
    let power = sys.power().expect("power");
    let snap = power.snapshot().expect("snapshot");
    println!("power_snapshot={snap:?}");
}
