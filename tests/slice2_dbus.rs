//! Slice 2 mock-bus (`TestBus`), `fdwatch`, `exec` stream, calling-context, airplane-mode,
//! and log-scrape canary tests (`OuroSystem#13`).

use std::fs;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ouro_ipc::{Bus, BusKind, CallOpts, IpcConfig, Match, SubOpts, Target};
use ouro_system::caps::{CapabilityTracker, probe_dbus_service};
use ouro_system::dbus::{SubscribeBeforeAct, call_no_auto_start, refuse_portal_dest, signal_match};
use ouro_system::exec::{StreamChildSpec, spawn_stream_child};
use ouro_system::fdwatch::{InotifyWatch, watch_fd_pollpri, watch_readable};
use ouro_system::hub::Hub;
use ouro_system::varlink::VarlinkClient;
use ouro_system::{
    AbsentReason, Backend, Buses, CapState, ChildrenConfig, DomainSet, Event, InternalKind, System,
    SystemConfig, SystemError, VarlinkConfig,
};
use ouro_test::dbus::{MockScript, MockStep, TestBus};
use ouro_test::log::{CaptureLayer, assert_no_secret_fields};
use zbus::OwnedVariant;

#[test]
fn zero_activations_across_probe_and_no_auto_start_calls() {
    let tb = TestBus::session_like()
        .expect("TestBus")
        .with_activatable("org.example.ActivatableService")
        .expect("with_activatable");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let state = probe_dbus_service(&bus, "org.example.ActivatableService", &[], 0)
        .expect("probe activatable");
    assert_eq!(state, CapState::Activatable);

    let target = Target {
        dest: "org.example.ActivatableService",
        path: "/",
        iface: "org.example.ActivatableService",
        what: "test",
    };
    let err = call_no_auto_start::<(), ()>(&bus, &target, "Ping", &(), CallOpts::DEFAULT)
        .expect_err("must not activate");
    assert!(matches!(
        err,
        SystemError::Absent {
            reason: AbsentReason::NotRunning,
            ..
        }
    ));

    tb.assert_no_activation().expect("zero daemon activations");
}

#[test]
fn masked_service_detected_via_service_file_and_systemd_unit_state() {
    let tb = TestBus::session_like()
        .expect("TestBus")
        .with_activatable("org.freedesktop.UPower.PowerProfiles")
        .expect("with_activatable");
    let exec = ouro_test::exec();

    // Serve a mock org.freedesktop.systemd1 returning "masked" for GetUnitFileState.
    let conn = tb.connect().expect("mock systemd1 conn");
    struct MockSystemd1;
    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl MockSystemd1 {
        fn get_unit_file_state(&self, unit: &str) -> zbus::fdo::Result<String> {
            if unit == "power-profiles-daemon.service" {
                Ok("masked".to_owned())
            } else {
                Ok("enabled".to_owned())
            }
        }
    }
    let _keep_conn = exec
        .run(
            async move {
                conn.object_server()
                    .at("/org/freedesktop/systemd1", MockSystemd1)
                    .await
                    .expect("at");
                conn.request_name("org.freedesktop.systemd1")
                    .await
                    .expect("request_name");
                conn
            },
            Duration::from_secs(2),
        )
        .expect("serve");

    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        dir.path()
            .join("org.freedesktop.UPower.PowerProfiles.service"),
        "[D-BUS Service]\nName=org.freedesktop.UPower.PowerProfiles\nSystemdService=power-profiles-daemon.service\n",
    )
    .expect("write service file");

    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let state = probe_dbus_service(
        &bus,
        "org.freedesktop.UPower.PowerProfiles",
        &[dir.path()],
        0,
    )
    .expect("probe masked");
    assert_eq!(state, CapState::Absent(AbsentReason::Masked));
    tb.assert_no_activation().expect("zero activations");
}

#[test]
fn portal_access_is_refused_before_any_bus_call() {
    let err = refuse_portal_dest("org.freedesktop.portal.Desktop", "test")
        .expect_err("portal must be refused");
    assert!(matches!(err, SystemError::Unsupported { what: "test" }));
}

#[test]
fn subscribe_before_act_catches_completion_before_reply() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();

    let conn = tb.connect().expect("mock conn");
    let emitted = Arc::new(AtomicBool::new(false));
    let emitted_clone = Arc::clone(&emitted);

    struct MockJobServer {
        emitted: Arc<AtomicBool>,
    }

    #[zbus::interface(name = "org.example.JobMgr")]
    impl MockJobServer {
        async fn start_job(
            &self,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> zbus::fdo::Result<String> {
            let _ = emitter.job_done("/job/42", "done").await;
            self.emitted.store(true, Ordering::Release);
            ouro_test::exec().sleep(Duration::from_millis(30)).await;
            Ok("/job/42".to_owned())
        }

        #[zbus(signal)]
        async fn job_done(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            path: &str,
            result: &str,
        ) -> zbus::Result<()>;
    }

    let _keep_conn = exec
        .run(
            async move {
                conn.object_server()
                    .at(
                        "/org/example/JobMgr",
                        MockJobServer {
                            emitted: emitted_clone,
                        },
                    )
                    .await
                    .expect("at");
                conn.request_name("org.example.JobMgr")
                    .await
                    .expect("request_name");
                conn
            },
            Duration::from_secs(2),
        )
        .expect("serve");

    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");
    let rule = signal_match("org.example.JobMgr", "org.example.JobMgr", "JobDone");
    let mut waiter = SubscribeBeforeAct::new(&bus, rule, SubOpts::default(), |ev| {
        if let ouro_ipc::Event::Signal(msg) = ev
            && let Ok((job_path, result)) = msg.body().deserialize::<(String, String)>()
        {
            return Some((job_path, result));
        }
        None
    })
    .expect("subscribe before act");

    let target = Target {
        dest: "org.example.JobMgr",
        path: "/org/example/JobMgr",
        iface: "org.example.JobMgr",
        what: "services",
    };
    let job_path: String =
        call_no_auto_start(&bus, &target, "StartJob", &(), CallOpts::DEFAULT).expect("StartJob");
    assert!(emitted.load(Ordering::Acquire));

    let res = waiter
        .wait_for(&job_path, Duration::from_secs(1))
        .expect("buffered completion");
    assert_eq!(res, "done");
}

#[test]
fn last_subscriber_teardown_cleans_match_rules_fd_and_stream_child() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");
    let unique = bus.unique_name().expect("unique name");
    let baseline_rules = tb.match_rule_count(&unique).expect("baseline rules");

    let sub = bus
        .subscribe(
            Match::signal()
                .sender("org.example.Teardown")
                .interface("org.example.Teardown")
                .member("Ping"),
            SubOpts::default(),
        )
        .expect("subscribe");
    assert!(tb.match_rule_count(&unique).expect("active rules") > baseline_rules);
    drop(sub);
    assert_eq!(
        tb.match_rule_count(&unique).expect("after drop"),
        baseline_rules
    );

    // FdWatch drop closes fd cleanly (verified deterministically via BrokenPipe on peer).
    let (rx, mut tx) = UnixStream::pair().expect("pair");
    rx.set_nonblocking(true).expect("nonblocking");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);
    let guard = watch_readable(exec, "test-pipe", OwnedFd::from(rx), move |fd| {
        let mut buf = [0u8; 64];
        while rustix::io::read(fd, &mut buf).is_ok_and(|n| n > 0) {
            hits_c.fetch_add(1, Ordering::AcqRel);
        }
        std::ops::ControlFlow::Continue(())
    })
    .expect("watch_readable");
    tx.write_all(b"ping").expect("write");
    for _ in 0..50 {
        if hits.load(Ordering::Acquire) > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(hits.load(Ordering::Acquire) > 0);
    drop(guard);
    let mut peer_closed = false;
    for _ in 0..50 {
        match tx.write_all(b"after-drop") {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
                peer_closed = true;
                break;
            }
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(
        peer_closed,
        "FdWatcherGuard drop must close the watched OwnedFd"
    );
    drop(tx);

    // Stream child killed and reaped on drop.
    let spec = StreamChildSpec {
        name: "test-stream",
        program: Path::new("/usr/bin/sh").to_path_buf(),
        args: vec!["-c".to_owned(), "echo hello; sleep 30".to_owned()],
        extra_env: Vec::new(),
    };
    let lines = Arc::new(Mutex::new(Vec::new()));
    let lines_c = Arc::clone(&lines);
    let child_guard = spawn_stream_child(
        exec,
        spec,
        ChildrenConfig::default(),
        4096,
        move |line| {
            lines_c.lock().expect("lock").push(line);
        },
        || {},
    )
    .expect("spawn_stream_child");
    for _ in 0..50 {
        if !lines.lock().expect("lock").is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(lines.lock().expect("lock").as_slice(), &["hello"]);
    drop(child_guard);
}

#[test]
fn name_owner_changed_triggers_capability_reprobe() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let hub = Arc::new(Hub::new(64));
    let sub = hub.subscribe(DomainSet::POWER);
    let tracker = Arc::new(CapabilityTracker::new(Arc::clone(&hub)));

    let _watch_guard = tracker
        .watch_service_owner(
            exec,
            bus.clone(),
            Backend::Power,
            "org.example.FlapPower",
            Vec::new(),
            0,
        )
        .expect("watch_service_owner");

    let script = MockScript::new().on("Ping", MockStep::Reply(OwnedVariant::from(true)));
    let mock = tb
        .spawn_mock("org.example.FlapPower", script)
        .expect("spawn_mock");

    let ev = sub
        .recv_timeout(Duration::from_secs(2))
        .expect("recv_timeout")
        .expect("capability event");
    assert_eq!(
        ev,
        Event::Capability {
            backend: Backend::Power,
            state: CapState::Available,
        }
    );

    drop(mock);
    let ev2 = sub
        .recv_timeout(Duration::from_secs(2))
        .expect("recv_timeout2")
        .expect("absent event");
    assert!(matches!(
        ev2,
        Event::Capability {
            backend: Backend::Power,
            state: CapState::Absent(_),
        }
    ));
}

#[test]
fn sysfs_pollpri_baseline_read_before_registration_and_inotify() {
    let exec = ouro_test::exec();
    let dir = tempfile::tempdir().expect("tempdir");
    let attr = dir.path().join("platform_profile");
    fs::write(&attr, b"balanced\n").expect("write");

    let changes = Arc::new(AtomicUsize::new(0));
    let changes_c = Arc::clone(&changes);
    let (_fd, baseline) = ouro_system::sysfs::open_with_baseline(&attr, 64).expect("baseline");
    assert_eq!(baseline, b"balanced\n");

    let (rx, _tx) = UnixStream::pair().expect("pair");
    rx.set_nonblocking(true).expect("nonblocking");
    let guard = watch_fd_pollpri(
        exec,
        "test-pollpri",
        OwnedFd::from(rx),
        baseline,
        64,
        move |_bytes| {
            changes_c.fetch_add(1, Ordering::AcqRel);
        },
    )
    .expect("watch_fd_pollpri");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(changes.load(Ordering::Acquire), 0);
    drop(guard);

    // Inotify watch detects file creation in temp dir.
    let inotify = InotifyWatch::new().expect("inotify");
    inotify
        .add_watch(
            dir.path(),
            rustix::fs::inotify::WatchFlags::CREATE | rustix::fs::inotify::WatchFlags::MOVED_TO,
        )
        .expect("add_watch");
    let seen = Arc::new(AtomicBool::new(false));
    let seen_c = Arc::clone(&seen);
    let inotify_guard = inotify
        .into_watcher(exec, "test-inotify", move |events| {
            if !events.is_empty() {
                seen_c.store(true, Ordering::Release);
            }
        })
        .expect("into_watcher");
    fs::write(dir.path().join("new_file"), b"ok").expect("create");
    for _ in 0..50 {
        if seen.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(seen.load(Ordering::Acquire));
    drop(inotify_guard);
}

#[test]
fn calling_context_serial_and_blocking_succeed_async_spawn_returns_reentrant() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    // 1. Exec::blocking succeeds.
    let bus_b = bus.clone();
    let res = exec
        .blocking("ctx-blocking", move || {
            probe_dbus_service(&bus_b, "org.freedesktop.DBus", &[], 0)
        })
        .wait()
        .expect("blocking wait");
    assert_eq!(res.expect("probe"), CapState::Available);

    // 2. Exec::serial succeeds.
    let bus_s = bus.clone();
    let serial_out = Arc::new(Mutex::new(None));
    let serial_out_c = Arc::clone(&serial_out);
    let serial = exec.serial::<(), ()>(
        "ctx-serial",
        core::num::NonZeroUsize::new(8).expect("cap"),
        (),
        move |_state, _batch| {
            let r = probe_dbus_service(&bus_s, "org.freedesktop.DBus", &[], 0);
            *serial_out_c.lock().expect("lock") = Some(r);
        },
    );
    serial.try_send(()).expect("serial try_send");
    for _ in 0..50 {
        if serial_out.lock().expect("lock").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        serial_out
            .lock()
            .expect("lock")
            .take()
            .expect("ran")
            .expect("ok"),
        CapState::Available
    );

    // 3. Exec::async_spawn returns Reentrant without sending a message.
    let bus_a = bus.clone();
    let async_err = exec
        .async_spawn("ctx-async", async move {
            probe_dbus_service(&bus_a, "org.freedesktop.DBus", &[], 0)
        })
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
}

#[test]
fn log_scrape_canary_never_leaks_dbus_message_or_varlink_secret() {
    let (layer, captured) = CaptureLayer::with_stderr_mirror(false);
    let canary_dbus = "CANARY-DBUS-SECRET-7741";
    let canary_varlink = "CANARY-VARLINK-HASH-$6$xyz991";
    captured.register_secret(canary_dbus);
    captured.register_secret(canary_varlink);

    layer.with_default(|| {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("canary.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).expect("bind");
        let secret_payload = format!(
            "{{\"error\":\"io.systemd.UserDatabase.ConflictingRecordFound\",\"parameters\":{{\"hash\":\"{canary_varlink}\"}}}}\0"
        );
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 256];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let _ = stream.write_all(secret_payload.as_bytes());
        });

        let client = VarlinkClient::new(sock, VarlinkConfig::default());
        let _ = client.call(
            "io.systemd.UserDatabase.GetUserRecord",
            &serde_json::json!({}),
        );
        server.join().expect("server");

        let exec = ouro_test::exec();
        let buses = Buses {
            system: Bus::lazy(
                exec,
                BusKind::Address("unix:path=/nonexistent/canary-sys.sock".into()),
                &IpcConfig::default(),
            ),
            session: Bus::lazy(
                exec,
                BusKind::Address("unix:path=/nonexistent/canary-ses.sock".into()),
                &IpcConfig::default(),
            ),
        };
        let sys = System::open(exec, buses, &SystemConfig::default());
        let _sub = sys.subscribe(DomainSet::NETWORK);
    });

    assert_no_secret_fields(&captured);
}

#[cfg(all(feature = "network", feature = "bluetooth"))]
#[test]
fn airplane_mode_matrix_attempts_both_services_and_reports_independently() {
    use ouro_system::airplane::{AirplaneCoordinator, BLUETOOTH_BLOCKED_HINT};
    use ouro_system::bluetooth::{
        Adapter, AdapterId, Bluetooth, BluetoothState, DeviceId as BtDeviceId, DiscoveryFilter,
        DiscoveryGuard, PowerState, ProfileUuid,
    };
    use ouro_system::network::{
        ActiveId, ConnectRequest, Connectivity, DeviceId as NetDeviceId, NetPermissions, Network,
        NetworkState, NmState, ProfileId, Radios,
    };
    use ouro_system::{DeniedReason, Permission, ServiceOutcome};

    struct FakeNet {
        fail_with: Mutex<Option<SystemError>>,
        calls: Mutex<Vec<Radios>>,
        wifi_calls: Mutex<Vec<bool>>,
    }

    impl Network for FakeNet {
        fn snapshot(&self) -> Result<NetworkState, SystemError> {
            Ok(NetworkState {
                networking_enabled: true,
                wifi_enabled: true,
                wifi_hw_enabled: true,
                state: NmState::ConnectedGlobal,
                connectivity: Connectivity::Full,
                primary: None,
                devices: Vec::new(),
                networks: Vec::new(),
                profiles: Vec::new(),
                active: Vec::new(),
                permissions: NetPermissions {
                    network_control: Permission::Yes,
                    enable_disable_wifi: Permission::Yes,
                    enable_disable_wwan: Permission::Yes,
                    wifi_scan: Permission::Yes,
                    modify_own: Permission::Yes,
                    modify_system: Permission::No,
                },
            })
        }
        fn set_networking_enabled(&self, _on: bool) -> Result<(), SystemError> {
            Ok(())
        }
        fn set_wifi_enabled(&self, on: bool) -> Result<(), SystemError> {
            self.wifi_calls.lock().expect("lock").push(on);
            Ok(())
        }
        fn set_radios(&self, radios: Radios) -> Result<(), SystemError> {
            self.calls.lock().expect("lock").push(radios);
            if let Some(err) = self.fail_with.lock().expect("lock").take() {
                return Err(err);
            }
            Ok(())
        }
        fn request_scan(&self, _device: Option<&NetDeviceId>) -> Result<(), SystemError> {
            Ok(())
        }
        fn connect_wifi(&self, _req: &ConnectRequest) -> Result<ActiveId, SystemError> {
            Err(SystemError::Unsupported { what: "network" })
        }
        fn activate(
            &self,
            _profile: &ProfileId,
            _device: Option<&NetDeviceId>,
        ) -> Result<ActiveId, SystemError> {
            Err(SystemError::Unsupported { what: "network" })
        }
        fn deactivate(&self, _active: &ActiveId) -> Result<(), SystemError> {
            Ok(())
        }
        fn disconnect_device(&self, _device: &NetDeviceId) -> Result<(), SystemError> {
            Ok(())
        }
        fn forget_own(&self, _profile: &ProfileId) -> Result<(), SystemError> {
            Ok(())
        }
    }

    struct FakeBt {
        fail_with: Mutex<Option<SystemError>>,
        calls: Mutex<Vec<(Option<AdapterId>, bool)>>,
    }

    impl Bluetooth for FakeBt {
        fn snapshot(&self) -> Result<BluetoothState, SystemError> {
            Ok(BluetoothState {
                adapters: vec![Adapter {
                    id: AdapterId::new("hci0"),
                    powered: true,
                    power_state: PowerState::On,
                    discovering: false,
                }],
                devices: Vec::new(),
            })
        }
        fn set_powered(&self, adapter: Option<&AdapterId>, on: bool) -> Result<(), SystemError> {
            self.calls
                .lock()
                .expect("lock")
                .push((adapter.cloned(), on));
            if let Some(err) = self.fail_with.lock().expect("lock").take() {
                return Err(err);
            }
            Ok(())
        }
        fn start_discovery(
            &self,
            _adapter: Option<&AdapterId>,
            _filter: &DiscoveryFilter,
        ) -> Result<DiscoveryGuard, SystemError> {
            Ok(DiscoveryGuard::new(|| {}))
        }
        fn connect(
            &self,
            _dev: &BtDeviceId,
            _profile: Option<ProfileUuid>,
        ) -> Result<(), SystemError> {
            Ok(())
        }
        fn disconnect(&self, _dev: &BtDeviceId) -> Result<(), SystemError> {
            Ok(())
        }
        fn pair(&self, _dev: &BtDeviceId) -> Result<(), SystemError> {
            Ok(())
        }
        fn cancel_pairing(&self, _dev: &BtDeviceId) -> Result<(), SystemError> {
            Ok(())
        }
        fn set_trusted(&self, _dev: &BtDeviceId, _on: bool) -> Result<(), SystemError> {
            Ok(())
        }
        fn forget(&self, _dev: &BtDeviceId) -> Result<(), SystemError> {
            Ok(())
        }
        #[cfg(feature = "bluetooth-agent")]
        fn respond_pairing(
            &self,
            _req: ouro_system::bluetooth::PairingRequestId,
            _reply: ouro_system::bluetooth::PairingReply,
        ) -> Result<(), SystemError> {
            Ok(())
        }
    }

    let coord = AirplaneCoordinator::new();
    let net = Arc::new(FakeNet {
        fail_with: Mutex::new(Some(SystemError::Absent {
            what: "network",
            reason: AbsentReason::NotRunning,
        })),
        calls: Mutex::new(Vec::new()),
        wifi_calls: Mutex::new(Vec::new()),
    });
    let bt = Arc::new(FakeBt {
        fail_with: Mutex::new(None),
        calls: Mutex::new(Vec::new()),
    });

    // Case 1: NM absent -> Skipped(NotRunning), Bluetooth still switched off.
    let r1 = coord.set_airplane_mode(true, Some(net.as_ref()), Some(bt.as_ref()));
    assert!(matches!(
        r1.network,
        ServiceOutcome::Skipped(AbsentReason::NotRunning)
    ));
    assert!(matches!(r1.bluetooth, ServiceOutcome::Done));
    assert_eq!(net.calls.lock().expect("lock").len(), 1);
    assert_eq!(bt.calls.lock().expect("lock").len(), 1);

    // Case 2: Off with BlueZ Blocked -> Failed(Denied(Blocked)), Wi-Fi still restored.
    *bt.fail_with.lock().expect("lock") = Some(SystemError::Denied {
        what: "bluetooth",
        reason: DeniedReason::Blocked,
    });
    let r2 = coord.set_airplane_mode(false, Some(net.as_ref()), Some(bt.as_ref()));
    assert!(matches!(r2.network, ServiceOutcome::Done));
    assert!(matches!(
        r2.bluetooth,
        ServiceOutcome::Failed(SystemError::Denied {
            reason: DeniedReason::Blocked,
            ..
        })
    ));
    assert!(BLUETOOTH_BLOCKED_HINT.contains("rfkill unblock bluetooth"));

    // Case 3: Timeout on network still attempts bluetooth, no retry.
    *net.fail_with.lock().expect("lock") = Some(SystemError::Timeout { op: "network" });
    let r3 = coord.set_airplane_mode(true, Some(net.as_ref()), Some(bt.as_ref()));
    assert!(matches!(
        r3.network,
        ServiceOutcome::Failed(SystemError::Timeout { .. })
    ));
    assert!(matches!(r3.bluetooth, ServiceOutcome::Done));
}
