//! Criterion 16 & Criterion 19 (e) confirmation contract tests (`OuroSystem#17`).
//!
//! Tests per-variant `ActionTarget::requirement()`, Click vs Phrase gesture enforcement,
//! table-driven `ClickTarget::matches_plan()` + `into_plan_intent()` against a real wire
//! `PlanReply` (under `privileged`), fail-closed `System::open_with_confirm(.., Err(..))` and
//! `System::open` under `confirm`, `PowerConfirm::set_plan` helper/privileged/ppd ordering,
//! and `DeletePlan::confirm`.

#![cfg(all(
    feature = "confirm",
    feature = "power",
    feature = "services",
    feature = "printers",
    feature = "snapshots",
))]
#![expect(
    clippy::disallowed_methods,
    reason = "Criterion 16 tests mint UserGesture::from_surface and tighten ConfirmLimits"
)]

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::Duration;

use ouro_config::SystemRoot;
use ouro_config::fs::RealFs;
use ouro_ipc::{Bus, BusKind, IpcConfig};
use ouro_privileged_client::confirm::{
    ConfirmLimits, ConfirmTarget, GestureKind, MintError, Requirement, UserGesture,
};
use ouro_system::confirm::check_confirmed_action;
use ouro_system::power::{PlanChoice, PowerPlan};
use ouro_system::printers::{JobId, PrinterAdmin, QueueName};
use ouro_system::services::{Force, Scope, UnitAction, UnitName};
use ouro_system::snapshots::{ConfigName, ConfirmedDelete, DeletePlan, SnapshotNo};
use ouro_system::{
    ActionTarget, Buses, ConfirmationReason, ConfirmedAction, System, SystemConfig, SystemError,
};
use tempfile::TempDir;

fn fixture_limits() -> (TempDir, ConfirmLimits) {
    let dir = TempDir::new().expect("tempdir");
    let etc = dir.path().join("etc/ouro");
    fs::create_dir_all(&etc).expect("mkdir etc/ouro");
    fs::set_permissions(dir.path().join("etc"), fs::Permissions::from_mode(0o755)).expect("chmod");
    fs::set_permissions(&etc, fs::Permissions::from_mode(0o755)).expect("chmod");

    let sys_toml = etc.join("system.toml");
    fs::write(&sys_toml, "version = 1\n").expect("write system.toml");
    fs::set_permissions(&sys_toml, fs::Permissions::from_mode(0o644)).expect("chmod");

    let priv_toml = etc.join("privileged.toml");
    fs::write(
        &priv_toml,
        "[privileged.confirm]\ngesture_max_age_ms = 5000\ntoken_max_age_ms = 60000\n",
    )
    .expect("write privileged.toml");
    fs::set_permissions(&priv_toml, fs::Permissions::from_mode(0o644)).expect("chmod");

    let uid = fs::metadata("/proc/self").expect("proc/self").uid();
    let root = SystemRoot::fixture(&RealFs, dir.path(), uid).expect("fixture SystemRoot");
    let limits = ConfirmLimits::load_from(root).expect("load fixture ConfirmLimits");
    (dir, limits)
}

fn click_gesture() -> UserGesture {
    UserGesture::from_surface(GestureKind::Click, None, false).expect("click gesture")
}

fn phrase_gesture(text: &str) -> UserGesture {
    UserGesture::from_surface(GestureKind::Phrase, Some(text.to_owned()), false)
        .expect("phrase gesture")
}

#[test]
fn requirement_table_normative_all_variants() {
    let unit = UnitName::new("cups.service");

    // 1. Unit { scope: System, force: Force::None, action: Start | Stop | Restart } => Click
    for action in [UnitAction::Start, UnitAction::Stop, UnitAction::Restart] {
        let target = ActionTarget::Unit {
            scope: Scope::System,
            unit: unit.clone(),
            action,
            force: Force::None,
        };
        assert_eq!(
            target.requirement(),
            Requirement::Click,
            "action={action:?}"
        );
    }

    // 2. Unit { scope: System, force: Force::None, action: Enable | Disable | TryRestart } => Phrase
    for (action, expected_verb) in [
        (UnitAction::Enable, "ENABLE"),
        (UnitAction::Disable, "DISABLE"),
        (UnitAction::TryRestart, "TRY-RESTART"),
    ] {
        let target = ActionTarget::Unit {
            scope: Scope::System,
            unit: unit.clone(),
            action,
            force: Force::None,
        };
        assert_eq!(
            target.requirement(),
            Requirement::Phrase {
                expected: format!("{expected_verb} cups.service"),
                root_shell_ack: false,
            },
            "action={action:?}"
        );
    }

    // 3. Unit { force: Force::Protected, .. } in EITHER scope, ALL 6 actions => FORCE <unit>
    for scope in [Scope::System, Scope::User] {
        for action in [
            UnitAction::Start,
            UnitAction::Stop,
            UnitAction::Restart,
            UnitAction::TryRestart,
            UnitAction::Enable,
            UnitAction::Disable,
        ] {
            let target = ActionTarget::Unit {
                scope,
                unit: unit.clone(),
                action,
                force: Force::Protected,
            };
            assert_eq!(
                target.requirement(),
                Requirement::Phrase {
                    expected: "FORCE cups.service".to_owned(),
                    root_shell_ack: false,
                },
                "scope={scope:?}, action={action:?}"
            );
        }
    }

    // 4. Unit { scope: User, force: Force::None, .. } => Click
    for action in [
        UnitAction::Start,
        UnitAction::Stop,
        UnitAction::Restart,
        UnitAction::TryRestart,
        UnitAction::Enable,
        UnitAction::Disable,
    ] {
        let target = ActionTarget::Unit {
            scope: Scope::User,
            unit: unit.clone(),
            action,
            force: Force::None,
        };
        assert_eq!(
            target.requirement(),
            Requirement::Click,
            "action={action:?}"
        );
    }

    // 5. Printer { action: Remove } => REMOVE PRINTER <queue>
    let queue = QueueName::new("Office_Laser");
    assert_eq!(
        ActionTarget::Printer {
            queue: queue.clone(),
            action: PrinterAdmin::Remove,
        }
        .requirement(),
        Requirement::Phrase {
            expected: "REMOVE PRINTER Office_Laser".to_owned(),
            root_shell_ack: false,
        }
    );

    // 6. Printer non-Remove, AddPrinter, DiscoverWithCups, CancelForeignJob => Click
    for action in [
        PrinterAdmin::SetEnabled(true),
        PrinterAdmin::SetEnabled(false),
        PrinterAdmin::SetAccepting(true),
        PrinterAdmin::SetAccepting(false),
        PrinterAdmin::SetDefault,
    ] {
        assert_eq!(
            ActionTarget::Printer {
                queue: queue.clone(),
                action,
            }
            .requirement(),
            Requirement::Click
        );
    }
    assert_eq!(
        ActionTarget::AddPrinter {
            queue,
            device_uri_digest: [0xAB; 32],
        }
        .requirement(),
        Requirement::Click
    );
    assert_eq!(
        ActionTarget::DiscoverWithCups.requirement(),
        Requirement::Click
    );
    assert_eq!(
        ActionTarget::CancelForeignJob(JobId(42)).requirement(),
        Requirement::Click
    );

    // 7. PowerPlan => Click
    for choice in [
        PlanChoice::Plan(PowerPlan::Performance),
        PlanChoice::Plan(PowerPlan::Balanced),
        PlanChoice::Plan(PowerPlan::PowerSaver),
        PlanChoice::Automatic,
    ] {
        assert_eq!(
            ActionTarget::PowerPlan(choice).requirement(),
            Requirement::Click
        );
    }

    // 8. SnapshotCreate => Click; SnapshotDelete => Phrase
    assert_eq!(
        ActionTarget::SnapshotCreate {
            config: ConfigName::new("root"),
        }
        .requirement(),
        Requirement::Click
    );
    assert_eq!(
        ActionTarget::SnapshotDelete {
            config: ConfigName::new("root"),
            numbers: vec![SnapshotNo(12), SnapshotNo(15)],
        }
        .requirement(),
        Requirement::Phrase {
            expected: "DELETE SNAPSHOTS root 12,15".to_owned(),
            root_shell_ack: false,
        }
    );
}

#[test]
fn click_mint_strength_enforcement_criterion_16() {
    let (_dir, limits) = fixture_limits();
    let unit = UnitName::new("pipewire.service");

    // Click MUST fail with GestureTooWeak for Force::Protected (both scopes, all actions)
    for scope in [Scope::System, Scope::User] {
        for action in [
            UnitAction::Start,
            UnitAction::Stop,
            UnitAction::Restart,
            UnitAction::TryRestart,
            UnitAction::Enable,
            UnitAction::Disable,
        ] {
            let target = ActionTarget::Unit {
                scope,
                unit: unit.clone(),
                action,
                force: Force::Protected,
            };
            assert_eq!(
                ConfirmedAction::mint(target.clone(), click_gesture(), &limits).unwrap_err(),
                MintError::GestureTooWeak,
                "Force::Protected must refuse Click: scope={scope:?} action={action:?}"
            );
            // Exact phrase succeeds
            let tok = ConfirmedAction::mint(
                target.clone(),
                phrase_gesture("FORCE pipewire.service"),
                &limits,
            )
            .expect("exact FORCE phrase succeeds");
            assert!(tok.check(&target, &limits).is_ok());
        }
    }

    // R80-7: FORCE token for Restart is TargetMismatch for TryRestart
    let restart_target = ActionTarget::Unit {
        scope: Scope::User,
        unit: unit.clone(),
        action: UnitAction::Restart,
        force: Force::Protected,
    };
    let try_restart_target = ActionTarget::Unit {
        scope: Scope::User,
        unit: unit.clone(),
        action: UnitAction::TryRestart,
        force: Force::Protected,
    };
    let tok = ConfirmedAction::mint(
        restart_target,
        phrase_gesture("FORCE pipewire.service"),
        &limits,
    )
    .expect("mint");
    assert_eq!(
        tok.check(&try_restart_target, &limits).unwrap_err(),
        MintError::TargetMismatch
    );

    // System Enable | Disable | TryRestart (Force::None) refuse Click
    for (action, phrase) in [
        (UnitAction::Enable, "ENABLE pipewire.service"),
        (UnitAction::Disable, "DISABLE pipewire.service"),
        (UnitAction::TryRestart, "TRY-RESTART pipewire.service"),
    ] {
        let target = ActionTarget::Unit {
            scope: Scope::System,
            unit: unit.clone(),
            action,
            force: Force::None,
        };
        assert_eq!(
            ConfirmedAction::mint(target.clone(), click_gesture(), &limits).unwrap_err(),
            MintError::GestureTooWeak
        );
        let tok = ConfirmedAction::mint(target.clone(), phrase_gesture(phrase), &limits)
            .expect("exact phrase");
        assert!(tok.check(&target, &limits).is_ok());
    }

    // System Start | Stop | Restart (Force::None) SUCCEED with Click (R6-2)
    for action in [UnitAction::Start, UnitAction::Stop, UnitAction::Restart] {
        let target = ActionTarget::Unit {
            scope: Scope::System,
            unit: unit.clone(),
            action,
            force: Force::None,
        };
        let tok = ConfirmedAction::mint(target.clone(), click_gesture(), &limits)
            .expect("system Start|Stop|Restart Force::None accepts Click");
        assert!(tok.check(&target, &limits).is_ok());
    }

    // Printer::Remove refuses Click; exact phrase succeeds
    let rm_printer = ActionTarget::Printer {
        queue: QueueName::new("HP_1"),
        action: PrinterAdmin::Remove,
    };
    assert_eq!(
        ConfirmedAction::mint(rm_printer.clone(), click_gesture(), &limits).unwrap_err(),
        MintError::GestureTooWeak
    );
    assert_eq!(
        ConfirmedAction::mint(rm_printer.clone(), phrase_gesture("REMOVE HP_1"), &limits)
            .unwrap_err(),
        MintError::PhraseMismatch
    );
    assert!(
        ConfirmedAction::mint(rm_printer, phrase_gesture("REMOVE PRINTER HP_1"), &limits).is_ok()
    );

    // SnapshotDelete refuses Click; exact phrase succeeds
    let snap_del = ActionTarget::SnapshotDelete {
        config: ConfigName::new("root"),
        numbers: vec![SnapshotNo(7), SnapshotNo(8)],
    };
    assert_eq!(
        ConfirmedAction::mint(snap_del.clone(), click_gesture(), &limits).unwrap_err(),
        MintError::GestureTooWeak
    );
    assert!(
        ConfirmedAction::mint(
            snap_del,
            phrase_gesture("DELETE SNAPSHOTS root 7,8"),
            &limits
        )
        .is_ok()
    );
}

#[test]
fn system_open_and_open_with_confirm_err_fail_closed() {
    let (_dir, limits) = fixture_limits();
    let exec = ouro_test::exec();
    let ipc = IpcConfig::default();
    let make_buses = || Buses {
        system: Bus::lazy(exec, BusKind::System, &ipc),
        session: Bus::lazy(exec, BusKind::Session, &ipc),
    };

    let cfg: SystemConfig =
        serde_json::from_value(serde_json::json!({ "power": { "plan_setter": "privileged" } }))
            .expect("cfg privileged");

    // 1. System::open under `confirm` fails closed with LimitsUntrusted
    let sys_open = System::open(exec, make_buses(), &cfg);
    assert!(matches!(
        sys_open.confirm_limits(),
        Err(SystemError::ConfirmationRequired {
            reason: ConfirmationReason::LimitsUntrusted,
        })
    ));
    let power_open = sys_open.power_confirm().expect("power_confirm available");
    let valid_tok = ConfirmedAction::mint(
        ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Balanced)),
        click_gesture(),
        &limits,
    )
    .expect("mint");
    let err = power_open
        .set_plan(PlanChoice::Plan(PowerPlan::Balanced), Some(valid_tok))
        .unwrap_err();
    assert!(
        matches!(
            err,
            SystemError::ConfirmationRequired {
                reason: ConfirmationReason::LimitsUntrusted,
            }
        ),
        "System::open under confirm must fail closed with LimitsUntrusted, got {err:?}"
    );

    // 2. System::open_with_confirm(.., Err(LimitsUntrusted)) fails closed
    let sys_err =
        System::open_with_confirm(exec, make_buses(), &cfg, Err(MintError::LimitsUntrusted));
    let power_err = sys_err.power_confirm().expect("power_confirm available");
    let valid_tok2 = ConfirmedAction::mint(
        ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Performance)),
        click_gesture(),
        &limits,
    )
    .expect("mint");
    let err2 = power_err
        .set_plan(PlanChoice::Plan(PowerPlan::Performance), Some(valid_tok2))
        .unwrap_err();
    assert!(
        matches!(
            err2,
            SystemError::ConfirmationRequired {
                reason: ConfirmationReason::LimitsUntrusted,
            }
        ),
        "open_with_confirm(Err) must fail closed, got {err2:?}"
    );

    // 3. Shared check_confirmed_action helper fails closed on Err limits, Missing, TargetMismatch, Stale
    let target = ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::PowerSaver));
    assert!(matches!(
        check_confirmed_action(Err(MintError::LimitsUntrusted), None, &target),
        Err(SystemError::ConfirmationRequired {
            reason: ConfirmationReason::LimitsUntrusted,
        })
    ));
    assert!(matches!(
        check_confirmed_action(Ok(&limits), None, &target),
        Err(SystemError::ConfirmationRequired {
            reason: ConfirmationReason::Missing,
        })
    ));
    let wrong_tok = ConfirmedAction::mint(
        ActionTarget::PowerPlan(PlanChoice::Automatic),
        click_gesture(),
        &limits,
    )
    .expect("mint");
    assert!(matches!(
        check_confirmed_action(Ok(&limits), Some(&wrong_tok), &target),
        Err(SystemError::ConfirmationRequired {
            reason: ConfirmationReason::TargetMismatch,
        })
    ));

    let tiny = limits.tighten(5_000, 1);
    let stale_tok = ConfirmedAction::mint(target.clone(), click_gesture(), &limits).expect("mint");
    std::thread::sleep(Duration::from_millis(10));
    assert!(matches!(
        check_confirmed_action(Ok(&tiny), Some(&stale_tok), &target),
        Err(SystemError::ConfirmationRequired {
            reason: ConfirmationReason::Stale,
        })
    ));

    // 4. PlanSetterKind::Helper returns SeparatePathRequired with /usr/bin/tlp BEFORE token check
    let helper_cfg: SystemConfig =
        serde_json::from_value(serde_json::json!({ "power": { "plan_setter": "helper" } }))
            .expect("cfg helper");
    let sys_helper = System::open_with_confirm(
        exec,
        make_buses(),
        &helper_cfg,
        Err(MintError::LimitsUntrusted),
    );
    let power_helper = sys_helper.power_confirm().expect("power_confirm");
    let err_helper = power_helper
        .set_plan(PlanChoice::Plan(PowerPlan::Performance), None)
        .unwrap_err();
    match err_helper {
        SystemError::SeparatePathRequired { command: Some(cmd) } => {
            assert_eq!(cmd.as_str(), "/usr/bin/tlp performance");
        }
        other => panic!("expected SeparatePathRequired with tlp command, got {other:?}"),
    }
    let err_auto = power_helper
        .set_plan(PlanChoice::Automatic, None)
        .unwrap_err();
    match err_auto {
        SystemError::SeparatePathRequired { command: Some(cmd) } => {
            assert_eq!(cmd.as_str(), "/usr/bin/tlp start");
        }
        other => panic!("expected SeparatePathRequired with tlp start, got {other:?}"),
    }
}

#[test]
fn delete_plan_direct_confirm_contract() {
    let (_dir, limits) = fixture_limits();
    let plan = DeletePlan::for_direct(
        ConfigName::new("root"),
        vec![SnapshotNo(3), SnapshotNo(4)],
        vec![SnapshotNo(0)],
    );
    assert_eq!(plan.phrase(), "DELETE SNAPSHOTS root 3,4");
    assert_eq!(plan.refused_protected(), &[SnapshotNo(0)]);

    assert_eq!(
        plan.confirm(click_gesture(), &limits).unwrap_err(),
        MintError::GestureTooWeak
    );
    assert_eq!(
        plan.confirm(phrase_gesture("DELETE SNAPSHOTS root 3"), &limits)
            .unwrap_err(),
        MintError::PhraseMismatch
    );
    let confirmed = plan
        .confirm(phrase_gesture("DELETE SNAPSHOTS root 3,4"), &limits)
        .expect("exact phrase confirms");
    assert!(matches!(confirmed, ConfirmedDelete::Direct(_)));
}

#[cfg(feature = "privileged")]
#[test]
fn power_auto_none_token_checks_limits_before_missing_when_privileged_owned() {
    let (_dir, limits) = fixture_limits();
    let tb = ouro_test::dbus::TestBus::session_like().expect("TestBus");
    let exec = ouro_test::exec();
    let priv_conn = tb.connect().expect("priv conn");
    let _priv_owner = exec
        .run(
            async move {
                priv_conn
                    .request_name("tech.moins.Ouro.Privileged")
                    .await
                    .expect("request privileged name");
                priv_conn
            },
            Duration::from_secs(2),
        )
        .expect("serve privileged owner");

    let bus = Bus::connect(
        exec,
        BusKind::Address(tb.address.clone()),
        &IpcConfig::default(),
    )
    .expect("connect test bus");
    let auto_cfg: SystemConfig =
        serde_json::from_value(serde_json::json!({ "power": { "plan_setter": "auto" } }))
            .expect("cfg auto");

    // Untrusted limits must take precedence over Missing when ppd is absent and privileged is owned.
    let sys_untrusted = System::open_with_confirm(
        exec,
        Buses {
            system: bus.clone(),
            session: bus.clone(),
        },
        &auto_cfg,
        Err(MintError::LimitsUntrusted),
    );
    let err_untrusted = sys_untrusted
        .power_confirm()
        .expect("power_confirm")
        .set_plan(PlanChoice::Plan(PowerPlan::Balanced), None)
        .unwrap_err();
    assert!(
        matches!(
            err_untrusted,
            SystemError::ConfirmationRequired {
                reason: ConfirmationReason::LimitsUntrusted,
            }
        ),
        "expected LimitsUntrusted before Missing under Auto+privileged, got {err_untrusted:?}"
    );

    // Trusted limits with confirmed == None still reports Missing.
    let sys_trusted = System::open_with_confirm(
        exec,
        Buses {
            system: bus.clone(),
            session: bus,
        },
        &auto_cfg,
        Ok(limits),
    );
    let err_missing = sys_trusted
        .power_confirm()
        .expect("power_confirm")
        .set_plan(PlanChoice::Plan(PowerPlan::Balanced), None)
        .unwrap_err();
    assert!(
        matches!(
            err_missing,
            SystemError::ConfirmationRequired {
                reason: ConfirmationReason::Missing,
            }
        ),
        "expected Missing with trusted limits under Auto+privileged, got {err_missing:?}"
    );
}
