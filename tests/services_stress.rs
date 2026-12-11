//! Stress test for `CORE-012g` Slice 1 (`OuroSystem#18`):
//! 5 000 `PropertiesChanged` signals across 500 units in `all` watch mode -> coalesced cleanly.

#![cfg(feature = "services")]

mod services_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_system::services::escape_unit_object_path;
use ouro_system::{Buses, DomainSet, ServicesWatchMode, System, SystemConfig};
use ouro_test::dbus::TestBus;
use services_support::{MockManager, MockSystemdState, run_async};
use zbus::{OwnedObjectPath, Variant};

#[test]
fn mock_systemd_5000_properties_changed_across_500_units_coalesces() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();

    let conn = tb.connect().expect("mock systemd conn");
    let state = Arc::new(Mutex::new(MockSystemdState {
        emit_conn: Some(conn.clone()),
        ..MockSystemdState::default()
    }));
    let c = conn.clone();
    let st_mgr = Arc::clone(&state);
    run_async(exec, async move {
        c.object_server()
            .at("/org/freedesktop/systemd1", MockManager { state: st_mgr })
            .await
            .expect("serve manager");
        c.request_name("org.freedesktop.systemd1")
            .await
            .expect("request org.freedesktop.systemd1");
    });

    let ipc = IpcConfig::default();
    let mut cfg_all = SystemConfig::default();
    cfg_all
        .services_mut()
        .set_watch_mode(ServicesWatchMode::All);
    let buses_all = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys_all = System::open(exec, buses_all, &cfg_all);
    let sub_all = sys_all.subscribe(DomainSet::SERVICES);

    let c = conn.clone();
    run_async(exec, async move {
        let invalidated: Vec<&str> = Vec::new();
        for i in 0..5_000usize {
            let unit_idx = i % 500;
            let path = escape_unit_object_path(&format!("stress-{unit_idx}.service"));
            let active = if i % 2 == 0 { "active" } else { "inactive" };
            let mut changed: HashMap<&str, Variant<'_>> = HashMap::new();
            changed.insert("ActiveState", Variant::from(active));
            c.emit_signal(
                Option::<&str>::None,
                path,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &("org.freedesktop.systemd1.Unit", changed, &invalidated),
            )
            .await
            .expect("emit stress prop");
        }
        let new_path =
            OwnedObjectPath::try_from(escape_unit_object_path("unit-new.service").as_str())
                .expect("new path");
        c.emit_signal(
            Option::<&str>::None,
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "UnitNew",
            &("unit-new.service", new_path),
        )
        .await
        .expect("emit UnitNew");
    });

    let mut received = 0usize;
    let dl = Instant::now() + Duration::from_secs(3);
    while Instant::now() < dl {
        match sub_all
            .recv_timeout(Duration::from_millis(150))
            .expect("recv")
        {
            Some(_) => received += 1,
            None => {
                if received > 0 {
                    break;
                }
            }
        }
    }
    assert!(
        received >= 1,
        "expected coalesced/resync events from 5 000 signal storm"
    );
    assert!(
        received < 2_500,
        "5 000 signals must coalesce or resync, got {received}"
    );
}
