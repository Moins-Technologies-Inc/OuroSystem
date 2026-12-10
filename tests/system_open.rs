//! `System::open` zero-I/O and < 1 ms latency contract tests (CORE-012 criterion 2).

use std::time::{Duration, Instant};

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_runtime::{AppInfo, AppKind, Exec};
use ouro_system::{Backend, Buses, CapState, System, SystemConfig};

fn test_exec() -> &'static Exec {
    static EXEC: std::sync::OnceLock<Exec> = std::sync::OnceLock::new();
    EXEC.get_or_init(|| {
        let rt = ouro_runtime::init(AppInfo {
            name: "ouro-system-open-test",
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
fn system_open_is_zero_io_and_under_one_millisecond() {
    let exec = test_exec();
    let ipc_cfg = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(
            exec,
            BusKind::Address("unix:path=/nonexistent/ouro-system-zero-io-sys.sock".into()),
            &ipc_cfg,
        ),
        session: Bus::lazy(
            exec,
            BusKind::Address("unix:path=/nonexistent/ouro-system-zero-io-ses.sock".into()),
            &ipc_cfg,
        ),
    };
    let cfg = SystemConfig::default();

    let start = Instant::now();
    let sys = System::open(exec, buses, &cfg);
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_millis(1),
        "System::open must return in < 1 ms with zero I/O, took {elapsed:?}"
    );

    let caps = sys.capabilities();
    for &backend in Backend::ALL {
        assert_eq!(
            caps.state(backend),
            &CapState::Unknown,
            "System::open must not probe {backend:?}"
        );
    }
}
