//! Hermetic mock-bus (`TestBus`) integration tests for `CORE-012e` Slice 1 (`OuroSystem#15`):
//! UPower batteries, ppd zero-activation & appear/disappear & `Set ActiveProfile`, logind
//! `Can*`/`perform`/`ListInhibitors`/`inhibit_lid_switch`/`PrepareForSleep`, tokenless setter
//! refusals, calling context (`Exec::serial`/`blocking` vs `async_spawn` -> `Reentrant`), and
//! IPC fault matrix.

#![cfg(feature = "power")]

use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_runtime::Interest;
use ouro_system::caps::CapabilityTracker;
use ouro_system::hub::Hub;
use ouro_system::power::{
    BatteryKind, PlanChoice, PlanSource, PlanSourceKind, PlanSysfs, Power, PowerAction,
    PowerBackend, PowerEvent, PowerPlan, RealPlanSysfs,
};
use ouro_system::{
    AbsentReason, Buses, DomainSet, Event, InternalKind, Permission, System, SystemConfig,
    SystemError,
};
use ouro_test::dbus::{MockScript, MockStep, TestBus};
use rustix::pipe::{PipeFlags, pipe_with};

struct AbsentSysfs;

impl PlanSysfs for AbsentSysfs {
    fn exists(&self, _path: &Path) -> bool {
        false
    }
    fn read_profile(&self, _path: &Path) -> Result<Vec<u8>, SystemError> {
        Err(SystemError::Absent {
            what: "sysfs",
            reason: AbsentReason::NoDevice,
        })
    }
    fn open_watch(&self, _path: &Path) -> Result<(OwnedFd, Vec<u8>), SystemError> {
        Err(SystemError::Absent {
            what: "sysfs",
            reason: AbsentReason::NoDevice,
        })
    }
    fn read_watch(&self, _fd: BorrowedFd<'_>) -> Result<Vec<u8>, SystemError> {
        Err(SystemError::Absent {
            what: "sysfs",
            reason: AbsentReason::NoDevice,
        })
    }
    fn watch_interest(&self) -> Interest {
        Interest::PRIORITY
    }
}

#[test]
fn mock_bus_ppd_zero_activation_appear_disappear_set_profile_upower_and_logind() {
    let tb = TestBus::session_like()
        .expect("TestBus")
        .with_activatable("org.freedesktop.UPower.PowerProfiles")
        .expect("with_activatable ppd")
        .with_activatable("net.hadess.PowerProfiles")
        .expect("with_activatable legacy ppd");
    let exec = ouro_test::exec();

    let upower_conn = tb.connect().expect("upower conn");
    struct MockUPower;
    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl MockUPower {
        #[zbus(property)]
        fn on_battery(&self) -> bool {
            false
        }
        #[zbus(property)]
        fn lid_is_present(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn lid_is_closed(&self) -> bool {
            false
        }
        fn enumerate_devices(&self) -> Vec<zbus::OwnedObjectPath> {
            vec![
                zbus::OwnedObjectPath::try_from("/org/freedesktop/UPower/devices/battery_BAT0")
                    .expect("p1"),
                zbus::OwnedObjectPath::try_from(
                    "/org/freedesktop/UPower/devices/mouse_hidpp_battery_0",
                )
                .expect("p2"),
                zbus::OwnedObjectPath::try_from("/org/freedesktop/UPower/devices/line_power_AC")
                    .expect("p3"),
            ]
        }
        fn get_display_device(&self) -> zbus::OwnedObjectPath {
            zbus::OwnedObjectPath::try_from("/org/freedesktop/UPower/devices/DisplayDevice")
                .expect("disp")
        }
    }

    struct MockDevice {
        power_supply: bool,
        dev_type: u32,
        percentage: f64,
        state: u32,
        model: String,
    }
    #[zbus::interface(name = "org.freedesktop.UPower.Device")]
    impl MockDevice {
        #[zbus(property)]
        fn power_supply(&self) -> bool {
            self.power_supply
        }
        #[zbus(property, name = "Type")]
        fn dev_type(&self) -> u32 {
            self.dev_type
        }
        #[zbus(property)]
        fn percentage(&self) -> f64 {
            self.percentage
        }
        #[zbus(property)]
        fn state(&self) -> u32 {
            self.state
        }
        #[zbus(property)]
        fn time_to_empty(&self) -> i64 {
            3_600
        }
        #[zbus(property)]
        fn time_to_full(&self) -> i64 {
            0
        }
        #[zbus(property)]
        fn warning_level(&self) -> u32 {
            1
        }
        #[zbus(property)]
        fn model(&self) -> &str {
            &self.model
        }
    }

    let logind_conn = tb.connect().expect("logind conn");
    let suspend_called = Arc::new(AtomicBool::new(false));
    let suspend_called_c = Arc::clone(&suspend_called);
    struct MockLogind {
        suspend_called: Arc<AtomicBool>,
    }
    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl MockLogind {
        #[zbus(property)]
        fn lid_closed(&self) -> bool {
            false
        }
        #[zbus(property)]
        fn handle_lid_switch(&self) -> &str {
            "suspend"
        }
        fn can_suspend(&self) -> &str {
            "yes"
        }
        fn can_hibernate(&self) -> &str {
            "challenge"
        }
        fn can_hybrid_sleep(&self) -> &str {
            "na"
        }
        fn can_suspend_then_hibernate(&self) -> &str {
            "no"
        }
        fn can_sleep(&self) -> &str {
            "yes"
        }
        fn can_power_off(&self) -> &str {
            "yes"
        }
        fn can_reboot(&self) -> &str {
            "challenge"
        }
        fn suspend(&self, interactive: bool) -> zbus::fdo::Result<()> {
            assert!(interactive, "perform must pass interactive=true");
            self.suspend_called.store(true, Ordering::Release);
            Ok(())
        }
        fn list_inhibitors(&self) -> Vec<(String, String, String, String, u32, u32)> {
            vec![(
                "sleep".to_owned(),
                "OuroTest".to_owned(),
                "Updating".to_owned(),
                "delay".to_owned(),
                1000,
                4242,
            )]
        }
        fn inhibit(
            &self,
            what: &str,
            who: &str,
            why: &str,
            mode: &str,
        ) -> zbus::fdo::Result<zbus::OwnedFd> {
            assert_eq!(what, "handle-lid-switch");
            assert!(!who.is_empty());
            assert!(!why.is_empty());
            assert_eq!(mode, "block");
            let (rx, _tx) = pipe_with(PipeFlags::CLOEXEC).expect("pipe");
            Ok(zbus::OwnedFd::from(rx))
        }
        #[zbus(signal)]
        async fn prepare_for_sleep(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            start: bool,
        ) -> zbus::Result<()>;
    }

    let (logind_keep, _upower_keep) = exec
        .run(
            async move {
                upower_conn
                    .object_server()
                    .at("/org/freedesktop/UPower", MockUPower)
                    .await
                    .expect("upower root");
                upower_conn
                    .object_server()
                    .at(
                        "/org/freedesktop/UPower/devices/battery_BAT0",
                        MockDevice {
                            power_supply: true,
                            dev_type: 2,
                            percentage: 85.0,
                            state: 2,
                            model: "BAT0-Model".into(),
                        },
                    )
                    .await
                    .expect("bat0");
                upower_conn
                    .object_server()
                    .at(
                        "/org/freedesktop/UPower/devices/DisplayDevice",
                        MockDevice {
                            power_supply: true,
                            dev_type: 2,
                            percentage: 85.0,
                            state: 2,
                            model: "Display".into(),
                        },
                    )
                    .await
                    .expect("display");
                upower_conn
                    .object_server()
                    .at(
                        "/org/freedesktop/UPower/devices/mouse_hidpp_battery_0",
                        MockDevice {
                            power_supply: false,
                            dev_type: 5,
                            percentage: 42.0,
                            state: 2,
                            model: "MX Master".into(),
                        },
                    )
                    .await
                    .expect("mouse");
                upower_conn
                    .object_server()
                    .at(
                        "/org/freedesktop/UPower/devices/line_power_AC",
                        MockDevice {
                            power_supply: true,
                            dev_type: 1,
                            percentage: 0.0,
                            state: 0,
                            model: "AC".into(),
                        },
                    )
                    .await
                    .expect("ac");
                upower_conn
                    .request_name("org.freedesktop.UPower")
                    .await
                    .expect("req upower");

                logind_conn
                    .object_server()
                    .at(
                        "/org/freedesktop/login1",
                        MockLogind {
                            suspend_called: suspend_called_c,
                        },
                    )
                    .await
                    .expect("logind");
                logind_conn
                    .request_name("org.freedesktop.login1")
                    .await
                    .expect("req logind");
                (logind_conn, upower_conn)
            },
            Duration::from_secs(3),
        )
        .expect("serve mocks");

    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let hub = Arc::new(Hub::new(64));
    let caps = Arc::new(CapabilityTracker::new(Arc::clone(&hub)));
    let backend = Arc::new(PowerBackend::new_with_seams(
        exec.clone(),
        bus,
        Arc::clone(&hub),
        Arc::clone(&caps),
        SystemConfig::default(),
        Arc::new(AbsentSysfs),
        PathBuf::from("/nonexistent/power_supply"),
    ));

    assert_eq!(backend.active_source(), Some(PlanSourceKind::UPowerAc));
    assert!(backend.has_system_battery().expect("has_system_battery"));
    let reading = backend.current().expect("current");
    assert_eq!(reading.source, PlanSourceKind::UPowerAc);
    assert_eq!(reading.plan, Some(PowerPlan::Performance));
    tb.assert_no_activation().expect("ppd never activated");

    let snap = backend.snapshot().expect("snapshot");
    assert!(!snap.on_battery);
    assert_eq!(snap.battery.as_ref().expect("BAT0").percent, 85);
    assert_eq!(snap.peripherals.len(), 1);
    assert_eq!(snap.peripherals[0].kind, BatteryKind::Mouse);
    assert_eq!(snap.peripherals[0].percent, 42);
    assert_eq!(
        backend.can(PowerAction::Hibernate).expect("can hibernate"),
        Permission::Auth
    );
    assert_eq!(
        backend.can(PowerAction::HybridSleep).expect("can hybrid"),
        Permission::No
    );

    backend.perform(PowerAction::Suspend).expect("perform");
    assert!(suspend_called.load(Ordering::Acquire));
    let inhibs = backend.inhibitors().expect("inhibitors");
    assert_eq!(inhibs.len(), 1);
    assert_eq!(inhibs[0].who, "OuroTest");
    let lid_guard = backend.inhibit_lid_switch("presentation").expect("inhibit");
    drop(lid_guard);

    let sub = hub.subscribe(DomainSet::POWER);
    let _watch = backend.activate_domain(DomainSet::POWER);
    let logind_ref = logind_keep.clone();
    exec.run(
        async move {
            let iface = logind_ref
                .object_server()
                .interface::<_, MockLogind>("/org/freedesktop/login1")
                .await
                .expect("iface");
            MockLogind::prepare_for_sleep(iface.signal_emitter(), false)
                .await
                .expect("emit");
        },
        Duration::from_secs(2),
    )
    .expect("emit sleep");

    let mut saw_sleep = false;
    for _ in 0..5 {
        if let Some(ev) = sub.recv_timeout(Duration::from_secs(1)).expect("recv")
            && ev == Event::Power(PowerEvent::PrepareForSleep(false))
        {
            saw_sleep = true;
            break;
        }
    }
    assert!(saw_sleep, "must deliver PrepareForSleep(false)");

    // ppd appears -> source switches to PowerProfilesDaemon, Set ActiveProfile works.
    let active_profile = Arc::new(Mutex::new("balanced".to_owned()));
    let active_profile_c = Arc::clone(&active_profile);
    struct MockPpd {
        profile: Arc<Mutex<String>>,
    }
    #[zbus::interface(name = "org.freedesktop.UPower.PowerProfiles")]
    impl MockPpd {
        #[zbus(property)]
        fn active_profile(&self) -> String {
            self.profile.lock().expect("lock").clone()
        }
        #[zbus(property)]
        fn set_active_profile(&self, val: &str) -> zbus::fdo::Result<()> {
            *self.profile.lock().expect("lock") = val.to_owned();
            Ok(())
        }
    }
    let ppd_conn = tb.connect().expect("ppd conn");
    let ppd_keep = exec
        .run(
            async move {
                ppd_conn
                    .object_server()
                    .at(
                        "/org/freedesktop/UPower/PowerProfiles",
                        MockPpd {
                            profile: active_profile_c,
                        },
                    )
                    .await
                    .expect("at ppd");
                ppd_conn
                    .request_name("org.freedesktop.UPower.PowerProfiles")
                    .await
                    .expect("req ppd");
                ppd_conn
            },
            Duration::from_secs(2),
        )
        .expect("serve ppd");

    let mut switched = false;
    for _ in 0..40 {
        if backend.active_source() == Some(PlanSourceKind::PowerProfilesDaemon) {
            switched = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(switched, "ppd appearance must switch active_source to ppd");
    assert_eq!(
        backend.current().expect("ppd current").plan,
        Some(PowerPlan::Balanced)
    );
    backend
        .set_plan_tokenless(PlanChoice::Plan(PowerPlan::PowerSaver))
        .expect("set_plan_tokenless via ppd");
    assert_eq!(active_profile.lock().expect("lock").as_str(), "power-saver");

    drop(ppd_keep);
    let mut fell_back = false;
    for _ in 0..40 {
        if backend.active_source() == Some(PlanSourceKind::UPowerAc) {
            fell_back = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(fell_back, "ppd disappearance must fall back to UPowerAc");
    tb.assert_no_activation().expect("still zero activations");
}

#[test]
fn set_plan_tokenless_refuses_helper_and_privileged_without_acting() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let cfg_helper: SystemConfig = serde_json::from_value(serde_json::json!({
        "power": { "plan_setter": "helper" }
    }))
    .expect("cfg_helper");
    let hub = Arc::new(Hub::new(32));
    let caps = Arc::new(CapabilityTracker::new(Arc::clone(&hub)));
    let b_helper = PowerBackend::new_with_seams(
        exec.clone(),
        bus.clone(),
        hub,
        caps,
        cfg_helper,
        Arc::new(RealPlanSysfs),
        PathBuf::from("/nonexistent/power_supply"),
    );
    assert!(matches!(
        b_helper.set_plan_tokenless(PlanChoice::Plan(PowerPlan::Performance)),
        Err(SystemError::SeparatePathRequired { command: None })
    ));

    let cfg_priv: SystemConfig = serde_json::from_value(serde_json::json!({
        "power": { "plan_setter": "privileged" }
    }))
    .expect("cfg_priv");
    let hub2 = Arc::new(Hub::new(32));
    let caps2 = Arc::new(CapabilityTracker::new(Arc::clone(&hub2)));
    let b_priv = PowerBackend::new_with_seams(
        exec.clone(),
        bus,
        hub2,
        caps2,
        cfg_priv,
        Arc::new(RealPlanSysfs),
        PathBuf::from("/nonexistent/power_supply"),
    );
    let err = b_priv
        .set_plan_tokenless(PlanChoice::Plan(PowerPlan::Balanced))
        .expect_err("privileged setter must refuse tokenless");
    #[cfg(feature = "privileged")]
    assert!(matches!(
        err,
        SystemError::ConfirmationRequired {
            reason: ouro_system::ConfirmationReason::Missing
        }
    ));
    #[cfg(not(feature = "privileged"))]
    {
        assert!(matches!(err, SystemError::Unsupported { what: "power" }));
        assert!(b_priv.plan_choices().is_empty());
    }
}

#[test]
fn calling_context_and_ipc_fault_matrix_for_power_backend() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect");

    let buses = Buses {
        system: bus.clone(),
        session: bus.clone(),
    };
    let sys = System::open(exec, buses, &SystemConfig::default());
    let power = sys.power().expect("System::power() must return Some");
    let plan_src = sys
        .plan_source()
        .expect("System::plan_source() must return Some");

    let p_block = Arc::clone(&power);
    let block_res = exec
        .blocking("power-ctx-blocking", move || {
            p_block.can(PowerAction::Suspend)
        })
        .wait()
        .expect("blocking wait");
    assert!(matches!(
        block_res,
        Err(SystemError::Absent {
            reason: AbsentReason::NotRunning,
            ..
        })
    ));

    let ps_serial = Arc::clone(&plan_src);
    let serial_done = Arc::new(AtomicBool::new(false));
    let serial_done_c = Arc::clone(&serial_done);
    let serial = exec.serial::<(), ()>(
        "power-ctx-serial",
        core::num::NonZeroUsize::new(8).expect("cap"),
        (),
        move |_st, _batch| {
            let _ = ps_serial.active_source();
            serial_done_c.store(true, Ordering::Release);
        },
    );
    serial.try_send(()).expect("serial send");
    for _ in 0..50 {
        if serial_done.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(serial_done.load(Ordering::Acquire));

    let p_async = Arc::clone(&power);
    let async_err = exec
        .async_spawn("power-ctx-async", async move {
            p_async.can(PowerAction::Suspend)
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

    let script = MockScript::new()
        .on(
            "CanSuspend",
            MockStep::Error {
                name: "org.freedesktop.DBus.Error.AccessDenied".into(),
                message: "denied".into(),
            },
        )
        .on(
            "CanReboot",
            MockStep::Reply(
                zbus::OwnedVariant::try_from(zbus::Variant::from("bogus-answer")).expect("var"),
            ),
        );
    let _mock = tb
        .spawn_mock("org.freedesktop.login1", script)
        .expect("spawn mock login1");
    let denied = power
        .can(PowerAction::Suspend)
        .expect_err("AccessDenied must map to Denied");
    assert!(matches!(denied, SystemError::Denied { .. }));
    let malformed = power
        .can(PowerAction::Reboot)
        .expect_err("bogus Can* string must map to Malformed");
    assert!(matches!(malformed, SystemError::Malformed { .. }));
}
