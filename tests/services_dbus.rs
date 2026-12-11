//! Hermetic mock-systemd (`TestBus`) integration tests for `CORE-012g` Slice 1 (`OuroSystem#18`).

#![cfg(feature = "services")]

mod services_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_system::services::{
    ActionOutcome, ActionStarted, ActiveState, ActiveStateFilter, Enablement, HelperFinished,
    HelperOutcome, JobResult, LoadState, Scope, ServicesEvent, UnitFilter, UnitName, UnitType,
    UserUnitAction, escape_unit_object_path,
};
use ouro_system::{
    Backend, Buses, CapState, DeniedReason, DomainSet, Event, InternalKind, ServicesWatchMode,
    System, SystemConfig, SystemError,
};
use ouro_test::dbus::TestBus;
use services_support::{
    JobBehavior, MockManager, MockServiceTrap, MockSystemdState, MockUnitProps, MockUnitRecord,
    OnlyByDepManager, run_async,
};
use zbus::{OwnedObjectPath, Variant};

fn spawn_mock_systemd(
    tb: &TestBus,
    exec: &ouro_runtime::Exec,
    units: Vec<MockUnitRecord>,
    unit_files: Vec<(String, String)>,
) -> (zbus::Connection, Arc<Mutex<MockSystemdState>>) {
    let conn = tb.connect().expect("mock systemd conn");
    let mut map = HashMap::new();
    for u in units {
        map.insert(u.name.clone(), u);
    }
    let state = Arc::new(Mutex::new(MockSystemdState {
        units: map.clone(),
        unit_files,
        emit_conn: Some(conn.clone()),
        ..MockSystemdState::default()
    }));
    let c = conn.clone();
    let st_mgr = Arc::clone(&state);
    let st_units = Arc::clone(&state);
    run_async(exec, async move {
        c.object_server()
            .at("/org/freedesktop/systemd1", MockManager { state: st_mgr })
            .await
            .expect("serve manager");
        for u in map.values() {
            c.object_server()
                .at(
                    u.object_path(),
                    MockUnitProps {
                        unit_name: u.name.clone(),
                        state: Arc::clone(&st_units),
                    },
                )
                .await
                .expect("serve unit props");
            c.object_server()
                .at(
                    u.object_path(),
                    MockServiceTrap {
                        state: Arc::clone(&st_units),
                    },
                )
                .await
                .expect("serve service trap");
        }
        c.request_name("org.freedesktop.systemd1")
            .await
            .expect("request org.freedesktop.systemd1");
    });
    (conn, state)
}

#[test]
fn mock_systemd_list_unit_is_active_no_service_props_and_max_units() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();

    let units = vec![
        MockUnitRecord::service("pipewire.service", "active", "running", "enabled"),
        MockUnitRecord::service("wireplumber.service", "inactive", "dead", "disabled"),
        MockUnitRecord::service(
            "systemd-fsck@dev-disk-by\\x2duuid-1234.service",
            "inactive",
            "dead",
            "static",
        ),
    ];
    let unit_files = vec![
        (
            "/usr/lib/systemd/user/pipewire.service".to_owned(),
            "enabled".to_owned(),
        ),
        (
            "/usr/lib/systemd/user/wireplumber.service".to_owned(),
            "disabled".to_owned(),
        ),
        (
            "/usr/lib/systemd/user/unloaded.service".to_owned(),
            "disabled".to_owned(),
        ),
    ];
    let (_conn, state) = spawn_mock_systemd(&tb, exec, units, unit_files);

    let cfg = SystemConfig::default();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys = System::open(exec, buses, &cfg);
    let svc = sys.services().expect("services backend enabled");

    // 1. list joins ListUnitsByPatterns + ListUnitFilesByPatterns in one pass, incl. escaped names.
    let listed = svc
        .list(Scope::System, &UnitFilter::default())
        .expect("list");
    assert_eq!(listed.len(), 4, "3 loaded + 1 unloaded unit file");
    let pw = listed
        .iter()
        .find(|u| u.name.as_ref() == "pipewire.service")
        .expect("pipewire");
    assert_eq!(pw.active, ActiveState::Active);
    assert_eq!(pw.enablement, Some(Enablement::Enabled));
    let unloaded = listed
        .iter()
        .find(|u| u.name.as_ref() == "unloaded.service")
        .expect("unloaded");
    assert_eq!(unloaded.enablement, Some(Enablement::Disabled));
    assert!(
        listed
            .iter()
            .any(|u| u.name.as_ref() == "systemd-fsck@dev-disk-by\\x2duuid-1234.service"),
        "escaped names must appear read-only in list"
    );

    // Filtered list (active only)
    let active_only = svc
        .list(
            Scope::System,
            &UnitFilter {
                types: vec![UnitType::Service],
                states: vec![ActiveStateFilter::Active],
                pattern: None,
            },
        )
        .expect("active list");
    assert_eq!(active_only.len(), 1);
    assert_eq!(active_only[0].name.as_ref(), "pipewire.service");

    // 2. unit() + is_active()
    let detail = svc
        .unit(Scope::System, &UnitName::new("pipewire.service"))
        .expect("unit detail");
    assert_eq!(detail.summary.active, ActiveState::Active);
    assert_eq!(detail.summary.load, LoadState::Loaded);
    assert!(detail.can_start);
    assert!(detail.can_stop);
    assert!(detail.active_enter.is_some());
    assert_eq!(detail.n_restarts, None);
    assert!(
        svc.is_active(Scope::System, &UnitName::new("pipewire.service"))
            .expect("is_active")
    );
    assert!(
        !svc.is_active(Scope::System, &UnitName::new("wireplumber.service"))
            .expect("is_active false")
    );
    assert!(
        !svc.is_active(Scope::System, &UnitName::new("missing.service"))
            .expect("unloaded is_active false")
    );
    assert!(matches!(
        svc.unit(Scope::System, &UnitName::new("missing.service")),
        Err(SystemError::Gone { what: "services" })
    ));

    // 3. ZERO .Service / Environment / ExecStart property or interface requested.
    {
        let st = state.lock().expect("st");
        assert!(
            !st.requested_ifaces.is_empty(),
            "expected at least one .Unit GetAll call"
        );
        assert!(
            st.requested_ifaces
                .iter()
                .all(|i| i == "org.freedesktop.systemd1.Unit"),
            "forbidden interface requested: {:?}",
            st.requested_ifaces
        );
        assert!(
            st.requested_props
                .iter()
                .all(|(_, p)| p != "Environment" && p != "ExecStart"),
            "forbidden property requested: {:?}",
            st.requested_props
        );
    }

    // 4. max_units bound truncates and sets CapState::Degraded.
    let mut cfg_small = SystemConfig::default();
    cfg_small.services_mut().set_max_units(2);
    let buses2 = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys2 = System::open(exec, buses2, &cfg_small);
    let svc2 = sys2.services().expect("svc2");
    let truncated = svc2
        .list(Scope::System, &UnitFilter::default())
        .expect("truncated list");
    assert_eq!(truncated.len(), 2);
    assert!(matches!(
        sys2.capabilities().state(Backend::Services),
        CapState::Degraded(_)
    ));

    // 5. ActionStarted::Helper read-only wait mapping (Applied, PostActionFailed, Other).
    let helper_ok = ActionStarted::Helper {
        job_id: "h1".into(),
        unit: "pipewire.service".into(),
        finished: HelperFinished {
            tx_id: "tx1".into(),
            outcome: HelperOutcome::Applied,
            job_result: None,
        },
    };
    let out_ok = svc
        .wait(&helper_ok, Duration::from_millis(1))
        .expect("helper applied");
    assert!(matches!(
        out_ok,
        ActionOutcome::Done {
            active: ActiveState::Active,
            ..
        }
    ));

    let helper_fail = ActionStarted::Helper {
        job_id: "h2".into(),
        unit: "pipewire.service".into(),
        finished: HelperFinished {
            tx_id: "tx2".into(),
            outcome: HelperOutcome::PostActionFailed,
            job_result: Some(JobResult::Other("start-limit-hit".into())),
        },
    };
    assert_eq!(
        svc.wait(&helper_fail, Duration::from_millis(1))
            .expect("helper post-action failed"),
        ActionOutcome::Failed(JobResult::Other("start-limit-hit".into()))
    );
}

#[test]
fn mock_systemd_act_user_job_races_foreign_ignored_timeout_enable_and_errors() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();

    let units = vec![
        MockUnitRecord::service("app.service", "inactive", "dead", "disabled"),
        MockUnitRecord::service("dbus-broker.service", "active", "running", "enabled"),
        MockUnitRecord {
            load_state: "masked".to_owned(),
            unit_file_state: "masked".to_owned(),
            ..MockUnitRecord::service("masked.service", "inactive", "dead", "masked")
        },
        MockUnitRecord::service("static.service", "inactive", "dead", "static"),
    ];
    let (_conn, state) = spawn_mock_systemd(&tb, exec, units, Vec::new());

    let cfg = SystemConfig::default();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys = System::open(exec, buses, &cfg);
    let svc = sys.services().expect("services");

    // 1. Protected refusal happens BEFORE any D-Bus call (zero mutating calls).
    assert!(matches!(
        svc.act_user(&UnitName::new("dbus-broker.service"), UserUnitAction::Stop),
        Err(SystemError::Denied {
            what: "services",
            reason: DeniedReason::Permission
        })
    ));
    assert!(matches!(
        svc.act_user(
            &UnitName::new("dbus-broker.service"),
            UserUnitAction::TryRestart
        ),
        Err(SystemError::Denied {
            what: "services",
            reason: DeniedReason::Permission
        })
    ));
    assert!(state.lock().expect("st").mutating_calls.is_empty());

    // Masked and static refusals happen BEFORE any mutating D-Bus call.
    assert!(
        svc.act_user(&UnitName::new("masked.service"), UserUnitAction::Start)
            .is_err()
    );
    assert!(
        svc.act_user(&UnitName::new("static.service"), UserUnitAction::Enable)
            .is_err()
    );
    assert!(state.lock().expect("st").mutating_calls.is_empty());

    // 2. act_user(Start) + JobRemoved -> wait Done; AddMatch installed before StartUnit.
    let started = svc
        .act_user(&UnitName::new("app.service"), UserUnitAction::Start)
        .expect("start");
    let unique = sys
        .buses()
        .session
        .unique_name()
        .expect("session unique name");
    assert!(
        tb.match_rule_count(&unique).expect("rules") >= 1,
        "JobRemoved match rule must be active"
    );
    let outcome = svc
        .wait(&started, Duration::from_secs(2))
        .expect("wait done");
    assert!(matches!(
        outcome,
        ActionOutcome::Done {
            active: ActiveState::Active,
            ..
        }
    ));

    // 3. TryRestart calls TryRestartUnit(name, "replace").
    let tr = svc
        .act_user(&UnitName::new("app.service"), UserUnitAction::TryRestart)
        .expect("try_restart");
    let _ = svc.wait(&tr, Duration::from_secs(2)).expect("tr wait");
    assert!(
        state
            .lock()
            .expect("st")
            .mutating_calls
            .iter()
            .any(|(v, n, m)| v == "TryRestartUnit" && n == "app.service" && m == "replace")
    );

    // 4. 100/100 runs: JobRemoved emitted BEFORE StartUnit reply resolves Done in < 10 ms.
    state.lock().expect("st").job_behavior = JobBehavior::EmitBeforeReply("done");
    let batch_start = Instant::now();
    for run in 0..100 {
        let s = svc
            .act_user(&UnitName::new("app.service"), UserUnitAction::Restart)
            .expect("fast restart");
        let res = svc
            .wait(&s, Duration::from_millis(10))
            .expect("fast wait must resolve from buffer within 10 ms");
        assert!(
            matches!(res, ActionOutcome::Done { .. }),
            "run {run}: expected Done, got {res:?}"
        );
    }
    assert!(
        batch_start.elapsed() < Duration::from_millis(1_000),
        "100 buffered act_user+wait cycles exceeded 10 ms/run average: {:?}",
        batch_start.elapsed()
    );

    // 5. Foreign JobRemoved ignored until our job arrives.
    state.lock().expect("st").job_behavior = JobBehavior::EmitForeignThenOurs;
    let s = svc
        .act_user(&UnitName::new("app.service"), UserUnitAction::Stop)
        .expect("stop with foreign");
    let out = svc
        .wait(&s, Duration::from_secs(2))
        .expect("must ignore foreign failed job and resolve ours");
    assert!(matches!(
        out,
        ActionOutcome::Done {
            active: ActiveState::Inactive,
            ..
        }
    ));

    // 6. Failed JobRemoved maps to ActionOutcome::Failed(JobResult::Failed).
    state.lock().expect("st").job_behavior = JobBehavior::EmitAfterReply("failed");
    let s_fail = svc
        .act_user(&UnitName::new("app.service"), UserUnitAction::Start)
        .expect("failing start");
    assert_eq!(
        svc.wait(&s_fail, Duration::from_secs(2))
            .expect("wait failed job"),
        ActionOutcome::Failed(JobResult::Failed)
    );

    // 6b. wait timeout when no JobRemoved arrives.
    state.lock().expect("st").job_behavior = JobBehavior::Hang;
    let s = svc
        .act_user(&UnitName::new("app.service"), UserUnitAction::Start)
        .expect("hanging start");
    assert!(matches!(
        svc.wait(&s, Duration::from_millis(60)),
        Err(SystemError::Timeout { op: "services" })
    ));

    // 7. Enable + Reload when reload_after_enablement = true.
    state.lock().expect("st").job_behavior = JobBehavior::EmitAfterReply("done");
    let en = svc
        .act_user(&UnitName::new("app.service"), UserUnitAction::Enable)
        .expect("enable");
    assert_eq!(state.lock().expect("st").reload_calls, 1);
    assert_eq!(
        svc.wait(&en, Duration::from_secs(1)).expect("wait enable"),
        ActionOutcome::Enablement(Enablement::Enabled)
    );

    // 8. AccessDenied & InteractiveAuthorizationRequired mapping.
    state.lock().expect("st").job_behavior = JobBehavior::FailError("AccessDenied");
    assert!(matches!(
        svc.act_user(&UnitName::new("app.service"), UserUnitAction::Start),
        Err(SystemError::Denied {
            what: "services",
            reason: DeniedReason::Permission
        })
    ));
    state.lock().expect("st").job_behavior =
        JobBehavior::FailError("InteractiveAuthorizationRequired");
    assert!(matches!(
        svc.act_user(&UnitName::new("app.service"), UserUnitAction::Start),
        Err(SystemError::Denied {
            what: "services",
            reason: DeniedReason::NeedsInteraction
        })
    ));

    // 9. Calling context (R10): Exec::serial succeeds; Exec::async_spawn returns Reentrant.
    state.lock().expect("st").job_behavior = JobBehavior::EmitBeforeReply("done");
    let svc_serial = Arc::clone(&svc);
    let (tx_serial, rx_serial) = std::sync::mpsc::channel();
    let serial = exec.serial(
        "svc-serial-check",
        std::num::NonZeroUsize::MIN,
        (),
        move |_, batch| {
            for () in batch.drain() {
                let res = svc_serial
                    .act_user(&UnitName::new("app.service"), UserUnitAction::Start)
                    .and_then(|s| svc_serial.wait(&s, Duration::from_secs(1)));
                let _ = tx_serial.send(res);
            }
        },
    );
    serial.try_send(()).expect("serial send");
    let serial_ok = rx_serial
        .recv_timeout(Duration::from_secs(2))
        .expect("serial reply");
    drop(serial);
    assert!(
        serial_ok.is_ok(),
        "Exec::serial must succeed: {serial_ok:?}"
    );

    let svc_async = Arc::clone(&svc);
    let async_res = exec
        .async_spawn("svc-reentrant-check", async move {
            svc_async.act_user(&UnitName::new("app.service"), UserUnitAction::Start)
        })
        .wait()
        .expect("async job");
    assert!(
        matches!(
            async_res,
            Err(SystemError::Internal {
                kind: InternalKind::Reentrant,
                ..
            })
        ),
        "Exec::async_spawn must return Reentrant, got {async_res:?}"
    );
}

#[test]
fn mock_systemd_only_by_dependency_maps_to_denied() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let conn = tb.connect().expect("conn");
    let state = Arc::new(Mutex::new(MockSystemdState {
        units: HashMap::from([(
            "dep-only.service".to_owned(),
            MockUnitRecord::service("dep-only.service", "inactive", "dead", "enabled"),
        )]),
        ..MockSystemdState::default()
    }));
    let c = conn.clone();
    let st_u = Arc::clone(&state);
    run_async(exec, async move {
        c.object_server()
            .at("/org/freedesktop/systemd1", OnlyByDepManager)
            .await
            .expect("serve dep manager");
        c.object_server()
            .at(
                escape_unit_object_path("dep-only.service"),
                MockUnitProps {
                    unit_name: "dep-only.service".to_owned(),
                    state: st_u,
                },
            )
            .await
            .expect("serve unit");
        c.request_name("org.freedesktop.systemd1")
            .await
            .expect("name");
    });

    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys = System::open(exec, buses, &SystemConfig::default());
    let svc = sys.services().expect("svc");
    let err = svc
        .act_user(
            &UnitName::new("dep-only.service"),
            UserUnitAction::TryRestart,
        )
        .expect_err("OnlyByDependency must error");
    assert!(matches!(
        err,
        SystemError::Denied {
            what: "services",
            reason: DeniedReason::Permission
        }
    ));
}

#[test]
fn mock_systemd_watch_subscribe_lifecycle_reexec_resync_and_all_mode_rules() {
    let tb = TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();

    let units = vec![
        MockUnitRecord::service("pipewire.service", "active", "running", "enabled"),
        MockUnitRecord::service("wireplumber.service", "active", "running", "enabled"),
    ];
    let (conn, state) = spawn_mock_systemd(&tb, exec, units, Vec::new());

    // 1. Default list mode: per-unit watch installs per-unit match rules + Subscribe/Unsubscribe.
    let cfg = SystemConfig::default();
    let ipc = IpcConfig::default();
    let buses = Buses {
        system: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
        session: Bus::lazy(exec, BusKind::Address(tb.address.clone()), &ipc),
    };
    let sys = System::open(exec, buses, &cfg);
    let svc = sys.services().expect("svc");
    let sub = sys.subscribe(DomainSet::SERVICES);

    let _ = svc.is_active(Scope::User, &UnitName::new("pipewire.service"));
    let unique = sys.buses().session.unique_name().expect("unique");
    let before_rules = tb.match_rule_count(&unique).expect("before");

    {
        let _guard = svc
            .watch(
                Scope::User,
                &[
                    UnitName::new("pipewire.service"),
                    UnitName::new("wireplumber.service"),
                ],
            )
            .expect("watch 2 units");
        assert_eq!(state.lock().expect("st").subscribe_calls, 1);
        let during_rules = tb.match_rule_count(&unique).expect("during");
        assert!(
            during_rules >= before_rules + 2,
            "expected >= 2 per-unit match rules (before={before_rules}, during={during_rules})"
        );

        // Emit PropertiesChanged on pipewire.service -> ServicesEvent::UnitChanged
        let c = conn.clone();
        run_async(exec, async move {
            let mut changed: HashMap<&str, Variant<'_>> = HashMap::new();
            changed.insert("ActiveState", Variant::from("inactive"));
            let invalidated: Vec<&str> = Vec::new();
            c.emit_signal(
                Option::<&str>::None,
                escape_unit_object_path("pipewire.service"),
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &("org.freedesktop.systemd1.Unit", changed, invalidated),
            )
            .await
            .expect("emit unit props");
        });

        let mut saw_change = false;
        let dl = Instant::now() + Duration::from_secs(2);
        while Instant::now() < dl {
            if let Some(Event::Services(ServicesEvent::UnitChanged {
                scope: Scope::User,
                name,
                active: ActiveState::Inactive,
            })) = sub.recv_timeout(Duration::from_millis(100)).expect("recv")
                && name.as_ref() == "pipewire.service"
            {
                saw_change = true;
                break;
            }
        }
        assert!(saw_change, "expected UnitChanged for pipewire.service");

        // Simulate daemon-reexec (release + re-acquire org.freedesktop.systemd1) -> Resync.
        let c = conn.clone();
        run_async(exec, async move {
            c.release_name("org.freedesktop.systemd1")
                .await
                .expect("release");
            c.request_name("org.freedesktop.systemd1")
                .await
                .expect("re-acquire");
        });

        let mut saw_resync = false;
        let dl = Instant::now() + Duration::from_secs(2);
        while Instant::now() < dl {
            if let Some(Event::Resync(Backend::Services)) =
                sub.recv_timeout(Duration::from_millis(100)).expect("recv")
            {
                saw_resync = true;
                break;
            }
        }
        assert!(saw_resync, "daemon-reexec owner change must emit Resync");
    }
    assert_eq!(state.lock().expect("st").unsubscribe_calls, 1);

    // 2. All mode: namespace + UnitNew/UnitRemoved match rules.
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

    let mut saw_units_changed = false;
    let dl = Instant::now() + Duration::from_secs(2);
    while Instant::now() < dl {
        if let Some(Event::Services(ServicesEvent::UnitsChanged(_))) = sub_all
            .recv_timeout(Duration::from_millis(100))
            .expect("recv")
        {
            saw_units_changed = true;
            break;
        }
    }
    assert!(
        saw_units_changed,
        "all mode must deliver UnitNew -> UnitsChanged"
    );
}
