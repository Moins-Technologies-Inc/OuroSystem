//! Slice 2 CORE-010 `idle_probe` test in an isolated test binary so no sibling test threads
//! perturb `/proc/self/task` context-switch measurements (`OuroSystem#13`).

use std::time::Duration;

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_system::{Buses, DomainSet, System, SystemConfig};
use ouro_test::idle::{DriverAllowList, IdleProbeOptions, idle_probe_with_options};

#[test]
fn idle_probe_zero_wakeups_while_subscribed_and_idle() {
    let exec = ouro_test::exec();
    let buses = Buses {
        system: Bus::lazy(
            exec,
            BusKind::Address("unix:path=/nonexistent/ouro-idle-sys.sock".into()),
            &IpcConfig::default(),
        ),
        session: Bus::lazy(
            exec,
            BusKind::Address("unix:path=/nonexistent/ouro-idle-ses.sock".into()),
            &IpcConfig::default(),
        ),
    };
    let sys = System::open(exec, buses, &SystemConfig::default());
    let _sub = sys.subscribe(DomainSet::NETWORK | DomainSet::POWER | DomainSet::SERVICES);

    let report = idle_probe_with_options(
        std::process::id(),
        Duration::from_secs(2),
        &DriverAllowList::default(),
        IdleProbeOptions {
            settle: Duration::from_millis(200),
            window_restarts: 1,
        },
    )
    .expect("idle_probe");
    assert!(
        report.gated_per_s <= 1.0,
        "idle voluntary switches/s must be <= 1.0, got {} (threads: {:?})",
        report.gated_per_s,
        report.threads
    );
}
