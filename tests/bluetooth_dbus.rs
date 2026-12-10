//! Hermetic mock-BlueZ (`TestBus`) integration tests for `CORE-012b` Slice 1 (`OuroSystem#14`):
//! `GetManagedObjects` projection, `InterfacesAdded`/`Removed`, adapter hot-unplug clearing
//! devices, `AlreadyConnected` -> `Ok`, `NotConnected` -> `Ok`, `InProgress` -> `Busy`,
//! `Blocked` -> soft-block error without `/dev/rfkill` write, `CallTimeout::Ms(connect_timeout_ms)`,
//! `DiscoveryGuard` drop calling `StopDiscovery`, 5 000 RSSI storm coalesced & dropped when no
//! guard exists, `Unstable` flap detector over live signals, 4 exact match rules, and calling
//! context (`Exec::serial`/`blocking` vs `async_spawn` -> `Reentrant`).

#![cfg(feature = "bluetooth")]

mod bluetooth_support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bluetooth_support::{
    BlockedAdapter1, ConnectMode, MockAdapter1, MockBluezState, MockDevice1, MockObjectManager,
    owned_str, run_async, sample_initial_objects,
};
use ouro_ipc::{Bus, BusKind, IpcConfig, Props};
use ouro_system::bluetooth::{
    AdapterId, BluetoothEvent, DeviceId, DiscoveryFilter, InterfaceMap, ProfileUuid, Transport,
};
use ouro_system::{
    Buses, DeniedReason, DomainSet, Event, InternalKind, System, SystemConfig, SystemError,
};
use ouro_test::dbus::TestBus;
use zbus::{OwnedObjectPath, Variant};

#[test]
fn mock_bluez_snapshot_signals_operations_discovery_rssi_storm_and_flap() {
    let tb = TestBus::session_like()
        .expect("TestBus")
        .with_activatable("org.bluez")
        .expect("with_activatable org.bluez");
    let exec = ouro_test::exec();

    let state = Arc::new(Mutex::new(MockBluezState {
        objects: sample_initial_objects(),
        powered: true,
        ..MockBluezState::default()
    }));

    let bluez_conn = tb.connect().expect("bluez conn");
    let st_om = Arc::clone(&state);
    let st_ad = Arc::clone(&state);
    let st_dev = Arc::clone(&state);
    let c = bluez_conn.clone();
    run_async(exec, async move {
        c.object_server()
            .at("/", MockObjectManager { state: st_om })
            .await
            .expect("serve OM");
        c.object_server()
            .at("/org/bluez/hci0", MockAdapter1 { state: st_ad })
            .await
            .expect("serve Adapter1");
        c.object_server()
            .at(
                "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01",
                MockDevice1 { state: st_dev },
            )
            .await
            .expect("serve Device1");
        c.request_name("org.bluez")
            .await
            .expect("request org.bluez");
    });

    let cfg = SystemConfig::default();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys = System::open(exec, buses, &cfg);
    let bt = sys.bluetooth().expect("bluetooth backend");

    // 1. Initial snapshot via GetManagedObjects (zero activation)
    let snap = bt.snapshot().expect("snapshot");
    assert_eq!(snap.adapters.len(), 1);
    assert_eq!(snap.adapters[0].id.as_str(), "hci0");
    assert_eq!(snap.devices.len(), 1);
    assert_eq!(snap.devices[0].id.as_str(), "hci0/AA:BB:CC:DD:EE:01");
    assert_eq!(snap.devices[0].battery, Some(72));
    assert!(snap.devices[0].audio);
    tb.assert_no_activation().expect("zero activation");

    // 2. Subscribe to BLUETOOTH domain and verify match rules clean up on drop
    let unique = sys
        .buses()
        .system
        .unique_name()
        .expect("connected unique name");
    let baseline_rules = tb.match_rule_count(&unique).expect("baseline rules");
    let sub = sys.subscribe(DomainSet::BLUETOOTH);
    let active_rules = tb.match_rule_count(&unique).expect("active rules");
    assert_eq!(
        active_rules - baseline_rules,
        5,
        "expected exactly 4 BlueZ signal rules + 1 NameOwnerChanged rule (baseline={baseline_rules}, active={active_rules})"
    );

    let dev_id = DeviceId::new("hci0/AA:BB:CC:DD:EE:01");

    // 3. Connect / AlreadyConnected -> Ok, InProgress -> Busy, ConnectProfile UUID
    bt.connect(&dev_id, None).expect("connect ok");
    state.lock().expect("st").connect_mode = ConnectMode::AlreadyConnected;
    bt.connect(&dev_id, None)
        .expect("AlreadyConnected must map to Ok");
    state.lock().expect("st").connect_mode = ConnectMode::InProgress;
    assert!(matches!(
        bt.connect(&dev_id, None),
        Err(SystemError::Busy { what: "bluetooth" })
    ));
    state.lock().expect("st").connect_mode = ConnectMode::Ok;
    bt.connect(&dev_id, Some(ProfileUuid::A2dpSink))
        .expect("connect_profile ok");
    assert_eq!(
        state.lock().expect("st").connect_profile_uuids,
        vec!["0000110b-0000-1000-8000-00805f9b34fb".to_owned()]
    );

    // 4. Disconnect / NotConnected -> Ok
    state.lock().expect("st").disconnect_not_connected = true;
    bt.disconnect(&dev_id).expect("NotConnected must map to Ok");

    // 5. Pair (just-works) sets trusted when trust_after_pair = true, CancelPairing DoesNotExist -> Ok
    bt.pair(&dev_id).expect("pair ok");
    assert_eq!(state.lock().expect("st").pair_called, 1);
    assert_eq!(state.lock().expect("st").trusted_updates, vec![true]);
    state.lock().expect("st").cancel_pairing_does_not_exist = true;
    bt.cancel_pairing(&dev_id)
        .expect("DoesNotExist on cancel_pairing -> Ok");

    // Drain PairingFinished event
    let mut saw_pair_finished = false;
    while let Ok(Some(ev)) = sub.recv_timeout(Duration::from_millis(50)) {
        if matches!(
            ev,
            Event::Bluetooth(BluetoothEvent::PairingFinished { ok: true, .. })
        ) {
            saw_pair_finished = true;
        }
    }
    assert!(saw_pair_finished, "expected PairingFinished {{ ok: true }}");

    // 6. RSSI-only PropertiesChanged dropped when NO DiscoveryGuard exists
    let c = bluez_conn.clone();
    run_async(exec, async move {
        let mut changed: HashMap<&str, Variant<'_>> = HashMap::new();
        changed.insert("RSSI", Variant::from(-60i16));
        let invalidated: Vec<&str> = Vec::new();
        c.emit_signal(
            Option::<&str>::None,
            "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01",
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &("org.bluez.Device1", changed, invalidated),
        )
        .await
        .expect("emit rssi without guard");
    });
    assert!(
        sub.recv_timeout(Duration::from_millis(120))
            .expect("recv")
            .is_none(),
        "RSSI-only update without DiscoveryGuard must be dropped"
    );

    // 7. DiscoveryGuard: SetDiscoveryFilter + StartDiscovery, 5 000 RSSI storm coalesced, StopDiscovery on drop
    {
        let _guard = bt
            .start_discovery(
                Some(&AdapterId::new("hci0")),
                &DiscoveryFilter {
                    transport: Transport::Auto,
                    min_rssi: Some(-90),
                },
            )
            .expect("start_discovery");
        {
            let st = state.lock().expect("st");
            assert_eq!(st.discovery_filter_calls, 1);
            assert_eq!(st.start_discovery_calls, 1);
            assert!(st.discovering);
        }

        // Emit 5 000 RSSI updates rapidly
        let c = bluez_conn.clone();
        run_async(exec, async move {
            let invalidated: Vec<&str> = Vec::new();
            for i in 0..5_000i32 {
                let rssi = -80i16 + (i % 40) as i16;
                let mut changed: HashMap<&str, Variant<'_>> = HashMap::new();
                changed.insert("RSSI", Variant::from(rssi));
                c.emit_signal(
                    Option::<&str>::None,
                    "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01",
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    &("org.bluez.Device1", changed, &invalidated),
                )
                .await
                .expect("emit rssi storm");
            }
        });

        let mut rssi_events = 0usize;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match sub.recv_timeout(Duration::from_millis(150)).expect("recv") {
                Some(Event::Bluetooth(BluetoothEvent::DeviceChanged { .. })) => {
                    rssi_events += 1;
                }
                Some(_) => {}
                None => {
                    if rssi_events > 0 {
                        break;
                    }
                }
            }
        }
        assert!(
            rssi_events >= 1,
            "expected at least one coalesced RSSI event"
        );
        assert!(
            rssi_events < 200,
            "5 000 RSSI updates must coalesce, got {rssi_events}"
        );
    }
    // Guard dropped -> StopDiscovery called
    assert_eq!(state.lock().expect("st").stop_discovery_calls, 1);
    assert!(!state.lock().expect("st").discovering);

    // 8. Flap detector: 4 Connected transitions within 1 minute -> Unstable event
    let c = bluez_conn.clone();
    run_async(exec, async move {
        let invalidated: Vec<&str> = Vec::new();
        for connected in [true, false, true, false] {
            let mut changed: HashMap<&str, Variant<'_>> = HashMap::new();
            changed.insert("Connected", Variant::from(connected));
            c.emit_signal(
                Option::<&str>::None,
                "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01",
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &("org.bluez.Device1", changed, &invalidated),
            )
            .await
            .expect("emit connected toggle");
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    });

    let mut saw_unstable = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !saw_unstable {
        if let Some(Event::Bluetooth(BluetoothEvent::Unstable { device })) =
            sub.recv_timeout(Duration::from_millis(200)).expect("recv")
        {
            assert_eq!(device, dev_id);
            saw_unstable = true;
        }
    }
    assert!(
        saw_unstable,
        "expected BluetoothEvent::Unstable after 4 transitions"
    );

    // 9. InterfacesAdded adds a second device, adapter hot-unplug (InterfacesRemoved) clears all devices
    let c = bluez_conn.clone();
    run_async(exec, async move {
        let iface_ref = c
            .object_server()
            .interface::<_, MockObjectManager>("/")
            .await
            .expect("om iface");
        let mut dev2_props: Props = HashMap::new();
        dev2_props.insert("Address".to_owned(), owned_str("22:33:44:55:66:77"));
        dev2_props.insert("Name".to_owned(), owned_str("MX Keys"));
        dev2_props.insert("Alias".to_owned(), owned_str("MX Keys"));
        let mut ifaces: InterfaceMap = HashMap::new();
        ifaces.insert("org.bluez.Device1".to_owned(), dev2_props);
        MockObjectManager::interfaces_added(
            iface_ref.signal_emitter(),
            OwnedObjectPath::try_from("/org/bluez/hci0/dev_22_33_44_55_66_77").expect("p2"),
            ifaces,
        )
        .await
        .expect("emit InterfacesAdded");
    });

    let mut saw_added = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !saw_added {
        if let Some(Event::Bluetooth(BluetoothEvent::DeviceAdded(id))) =
            sub.recv_timeout(Duration::from_millis(200)).expect("recv")
            && id.as_str() == "hci0/22:33:44:55:66:77"
        {
            saw_added = true;
        }
    }
    assert!(saw_added, "expected DeviceAdded for dev2");

    // Hot-unplug adapter hci0 -> clears both devices
    let c = bluez_conn.clone();
    run_async(exec, async move {
        let iface_ref = c
            .object_server()
            .interface::<_, MockObjectManager>("/")
            .await
            .expect("om iface");
        MockObjectManager::interfaces_removed(
            iface_ref.signal_emitter(),
            OwnedObjectPath::try_from("/org/bluez/hci0").expect("hci0"),
            vec!["org.bluez.Adapter1".to_owned()],
        )
        .await
        .expect("emit InterfacesRemoved");
    });

    let mut saw_adapters_changed = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !saw_adapters_changed {
        if let Some(Event::Bluetooth(BluetoothEvent::AdaptersChanged)) =
            sub.recv_timeout(Duration::from_millis(200)).expect("recv")
        {
            saw_adapters_changed = true;
        }
    }
    assert!(
        saw_adapters_changed,
        "expected AdaptersChanged on hot-unplug"
    );
    let snap_after = bt.snapshot().expect("snapshot after unplug");
    assert!(snap_after.adapters.is_empty());
    assert!(snap_after.devices.is_empty());

    // 10. Drop subscription -> match rules return to baseline
    drop(sub);
    let mut returned = false;
    for _ in 0..20 {
        if tb.match_rule_count(&unique).expect("rules") == baseline_rules {
            returned = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        returned,
        "match rules must return to baseline after unsubscribe"
    );
}

#[test]
fn mock_bluez_blocked_soft_rfkill_connect_timeout_forget_and_calling_context() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();

    let state = Arc::new(Mutex::new(MockBluezState {
        objects: sample_initial_objects(),
        powered: false,
        connect_mode: ConnectMode::Hang,
        ..MockBluezState::default()
    }));

    let bluez_conn = tb.connect().expect("bluez conn");
    let st_om = Arc::clone(&state);
    let st_dev = Arc::clone(&state);
    let st_ad = Arc::clone(&state);
    let c = bluez_conn.clone();
    run_async(exec, async move {
        c.object_server()
            .at("/", MockObjectManager { state: st_om })
            .await
            .expect("serve OM");
        c.object_server()
            .at("/org/bluez/hci0", BlockedAdapter1)
            .await
            .expect("serve BlockedAdapter1");
        c.object_server()
            .at(
                "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01",
                MockDevice1 { state: st_dev },
            )
            .await
            .expect("serve Device1");
        c.request_name("org.bluez")
            .await
            .expect("request org.bluez");
    });

    // Configure short connect_timeout_ms = 250ms to verify CallTimeout::Ms(connect_timeout_ms)
    let mut cfg = SystemConfig::default();
    cfg.bluetooth_mut().set_connect_timeout_ms(250);
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys = System::open(exec, buses, &cfg);
    let bt = sys.bluetooth().expect("bluetooth backend");

    // 1. Blocked error maps to Denied(Blocked) without touching /dev/rfkill
    let err = bt
        .set_powered(Some(&AdapterId::new("hci0")), true)
        .unwrap_err();
    assert!(
        matches!(
            err,
            SystemError::Denied {
                what: "bluetooth",
                reason: DeniedReason::Blocked
            }
        ),
        "expected Denied(Blocked), got {err:?}"
    );

    // 2. Connect deadline honors CallTimeout::Ms(connect_timeout_ms) (250ms, not 3000ms default)
    let dev_id = DeviceId::new("hci0/AA:BB:CC:DD:EE:01");
    let t0 = Instant::now();
    let err = bt.connect(&dev_id, None).unwrap_err();
    let elapsed = t0.elapsed();
    assert!(matches!(err, SystemError::Timeout { .. }), "got {err:?}");
    assert!(
        elapsed < Duration::from_secs(2),
        "connect must time out near 250ms, took {elapsed:?}"
    );

    // 3. Invalid DeviceId rejected before any D-Bus call
    let bad_dev = DeviceId::new("hci0/NOT-A-MAC");
    assert!(matches!(
        bt.connect(&bad_dev, None),
        Err(SystemError::Invalid {
            what: "bluetooth",
            ..
        })
    ));

    // 4. Calling context: Exec::serial & Exec::blocking succeed; Exec::async_spawn -> Reentrant
    let bt_blocking = Arc::clone(&bt);
    let ok_blocking = exec
        .blocking("bt-ctx-blocking", move || bt_blocking.snapshot().is_ok())
        .wait()
        .expect("blocking wait");
    assert!(ok_blocking);

    let bt_serial = Arc::clone(&bt);
    let serial_ok = Arc::new(AtomicBool::new(false));
    let serial_ok_c = Arc::clone(&serial_ok);
    let serial = exec.serial::<(), ()>(
        "bt-ctx-serial",
        core::num::NonZeroUsize::new(8).expect("cap"),
        (),
        move |_st, _batch| {
            if bt_serial.snapshot().is_ok() {
                serial_ok_c.store(true, Ordering::Release);
            }
        },
    );
    serial.try_send(()).expect("serial send");
    for _ in 0..50 {
        if serial_ok.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(serial_ok.load(Ordering::Acquire));

    let bt_async = Arc::clone(&bt);
    let async_err = exec
        .async_spawn("bt-ctx-reentrant", async move { bt_async.snapshot() })
        .wait()
        .expect("async wait")
        .expect_err("must refuse reentrant");
    assert!(matches!(
        async_err,
        SystemError::Internal {
            kind: InternalKind::Reentrant,
            ..
        }
    ));

    // 5. Forget calls Adapter1.RemoveDevice (re-serve MockAdapter1 for RemoveDevice)
    let c = bluez_conn.clone();
    run_async(exec, async move {
        c.object_server()
            .remove::<BlockedAdapter1, _>("/org/bluez/hci0")
            .await
            .expect("remove blocked");
        c.object_server()
            .at("/org/bluez/hci0", MockAdapter1 { state: st_ad })
            .await
            .expect("serve MockAdapter1");
    });
    bt.forget(&dev_id).expect("forget ok");
    assert_eq!(
        state.lock().expect("st").removed_devices,
        vec!["/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01".to_owned()]
    );
}
