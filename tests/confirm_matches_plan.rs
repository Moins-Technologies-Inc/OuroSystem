//! Criterion 16 table-driven `ClickTarget::matches_plan` + `into_plan_intent` wire tests
//! against a mock `Privileged1` helper on `TestBus` (`OuroSystem#17`, feature `privileged`).

#![cfg(all(
    feature = "privileged",
    feature = "power",
    feature = "services",
    feature = "printers",
    feature = "snapshots",
))]
#![expect(
    clippy::disallowed_methods,
    reason = "Criterion 16 tests mint UserGesture::from_surface"
)]

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use ouro_config::SystemRoot;
use ouro_config::fs::RealFs;
use ouro_privileged_client::confirm::{ConfirmLimits, GestureKind, UserGesture};
use ouro_system::ActionTarget;
use ouro_system::power::{PlanChoice, PowerPlan};
use ouro_system::printers::{JobId, PrinterAdmin, QueueName};
use ouro_system::services::{Force, Scope, UnitAction, UnitName};
use ouro_system::snapshots::{ConfigName, SnapshotNo};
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

#[cfg(feature = "privileged")]
mod matches_plan_wire_tests {
    use std::collections::BTreeMap;

    use ouro_ipc::{Bus, BusKind, IpcConfig, NameMode, Version};
    use ouro_privileged_client::confirm::{ClickTarget, Confirmed};
    use ouro_privileged_client::{
        Client, ClientConfig, PRIVILEGED_BUS_NAME, PRIVILEGED_PATH, ParamValue, PlanReply, Start,
    };
    use ouro_test::dbus::TestBus;
    use zbus::{OwnedVariant, Str};

    use super::*;

    type WireMap = BTreeMap<String, OwnedVariant>;
    type PlanWireReply = (String, String, WireMap, WireMap);

    struct FakePlanHelper;

    #[zbus::interface(name = "tech.moins.Ouro.Privileged1")]
    impl FakePlanHelper {
        fn plan(&self, recipe: &str, params: WireMap) -> zbus::fdo::Result<PlanWireReply> {
            let mut confirm = BTreeMap::new();
            let is_phrase = params.contains_key("force_phrase");
            if is_phrase {
                confirm.insert("kind".to_owned(), OwnedVariant::from(Str::from("phrase")));
                confirm.insert(
                    "expected".to_owned(),
                    OwnedVariant::from(Str::from("CONFIRM IT")),
                );
                confirm.insert("root_shell_ack".to_owned(), OwnedVariant::from(false));
            } else {
                confirm.insert("kind".to_owned(), OwnedVariant::from(Str::from("click")));
            }

            let mut plan = BTreeMap::new();
            plan.insert("tier".to_owned(), OwnedVariant::from(Str::from("low")));
            plan.insert("op_count".to_owned(), OwnedVariant::from(1u64));
            plan.insert("action_timeout_s".to_owned(), OwnedVariant::from(30u64));
            let plan_id = format!("plan-{recipe}");
            let digest = format!("digest-{recipe}");
            Ok((plan_id, digest, confirm, plan))
        }
    }

    fn make_plan(client: &Client, recipe: &str, kvs: &[(&str, &str)]) -> PlanReply {
        let mut params = BTreeMap::new();
        for &(k, v) in kvs {
            params.insert(k.to_owned(), ParamValue::Str(v.to_owned()));
        }
        client.plan(recipe, &params, Start::Never).expect("plan")
    }

    #[test]
    fn matches_plan_table_driven_positive_and_negative() {
        let (_dir, limits) = fixture_limits();
        let tbus = TestBus::session_like().expect("test bus");
        let exec = ouro_test::exec();
        let cfg = IpcConfig::default();

        let helper_bus =
            Bus::connect(exec, BusKind::Address(tbus.address.clone()), &cfg).expect("helper bus");
        let _name = helper_bus
            .own_name(PRIVILEGED_BUS_NAME, NameMode::Unique)
            .expect("own name");
        let _served = helper_bus
            .serve(PRIVILEGED_PATH, FakePlanHelper, Version::new(1, 0, &[]))
            .expect("serve");

        let client_bus =
            Bus::connect(exec, BusKind::Address(tbus.address.clone()), &cfg).expect("client bus");
        let client = Client::new(client_bus, ClientConfig::default()).expect("client");

        // Plans for each recipe
        let pp_perf = make_plan(&client, "power-plan", &[("mode", "performance")]);
        let pp_bal = make_plan(&client, "power-plan", &[("mode", "balanced")]);
        let pp_ps = make_plan(&client, "power-plan", &[("mode", "power-saver")]);
        let pp_auto = make_plan(&client, "power-plan", &[("mode", "automatic")]);
        let pp_phrase = make_plan(
            &client,
            "power-plan",
            &[("mode", "balanced"), ("force_phrase", "1")],
        );

        let snap_root = make_plan(
            &client,
            "snapshots",
            &[("action", "create"), ("config", "root")],
        );
        let snap_home = make_plan(
            &client,
            "snapshots",
            &[("action", "create"), ("config", "home")],
        );
        let snap_delete_action = make_plan(
            &client,
            "snapshots",
            &[("action", "delete"), ("config", "root")],
        );

        let uc_start = make_plan(
            &client,
            "unit-control",
            &[("unit", "cups.service"), ("verb", "start")],
        );
        let uc_stop = make_plan(
            &client,
            "unit-control",
            &[("unit", "cups.service"), ("verb", "stop")],
        );
        let uc_restart = make_plan(
            &client,
            "unit-control",
            &[("unit", "cups.service"), ("verb", "restart")],
        );
        let uc_other_unit = make_plan(
            &client,
            "unit-control",
            &[("unit", "sshd.service"), ("verb", "restart")],
        );
        let uc_phrase = make_plan(
            &client,
            "unit-control",
            &[
                ("unit", "cups.service"),
                ("verb", "restart"),
                ("force_phrase", "1"),
            ],
        );

        // Positive cases
        assert!(
            ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Performance))
                .matches_plan(&pp_perf)
        );
        assert!(
            ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Balanced)).matches_plan(&pp_bal)
        );
        assert!(
            ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::PowerSaver)).matches_plan(&pp_ps)
        );
        assert!(ActionTarget::PowerPlan(PlanChoice::Automatic).matches_plan(&pp_auto));

        assert!(
            ActionTarget::SnapshotCreate {
                config: ConfigName::new("root"),
            }
            .matches_plan(&snap_root)
        );

        for (action, plan) in [
            (UnitAction::Start, &uc_start),
            (UnitAction::Stop, &uc_stop),
            (UnitAction::Restart, &uc_restart),
        ] {
            let target = ActionTarget::Unit {
                scope: Scope::System,
                unit: UnitName::new("cups.service"),
                action,
                force: Force::None,
            };
            assert!(target.matches_plan(plan), "expected match for {action:?}");
            // Full into_plan_intent conversion succeeds
            let tok = Confirmed::mint(target, click_gesture(), &limits).expect("mint");
            let intent = tok
                .into_plan_intent(plan, &limits)
                .expect("into_plan_intent");
            assert!(intent.check_plan(plan, &limits).is_ok());
        }

        // Negative cases: wrong mode / wrong recipe / phrase confirm
        assert!(
            !ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Balanced)).matches_plan(&pp_perf)
        );
        assert!(
            !ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Balanced))
                .matches_plan(&snap_root)
        );
        assert!(
            !ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Balanced))
                .matches_plan(&pp_phrase)
        );

        assert!(
            !ActionTarget::SnapshotCreate {
                config: ConfigName::new("root"),
            }
            .matches_plan(&snap_home)
        );
        assert!(
            !ActionTarget::SnapshotCreate {
                config: ConfigName::new("root"),
            }
            .matches_plan(&snap_delete_action)
        );
        assert!(
            !ActionTarget::SnapshotCreate {
                config: ConfigName::new("root"),
            }
            .matches_plan(&pp_bal)
        );

        // Negative cases for Unit: wrong unit, wrong verb, Phrase plan, TryRestart/Enable/Disable,
        // Force::Protected, Scope::User
        let sys_restart = ActionTarget::Unit {
            scope: Scope::System,
            unit: UnitName::new("cups.service"),
            action: UnitAction::Restart,
            force: Force::None,
        };
        assert!(!sys_restart.matches_plan(&uc_other_unit));
        assert!(!sys_restart.matches_plan(&uc_stop));
        assert!(!sys_restart.matches_plan(&uc_phrase));
        assert!(!sys_restart.matches_plan(&pp_bal));

        for forbidden_action in [
            UnitAction::TryRestart,
            UnitAction::Enable,
            UnitAction::Disable,
        ] {
            let target = ActionTarget::Unit {
                scope: Scope::System,
                unit: UnitName::new("cups.service"),
                action: forbidden_action,
                force: Force::None,
            };
            assert!(!target.matches_plan(&uc_restart));
            assert!(!target.matches_plan(&uc_start));
        }

        let protected_unit = ActionTarget::Unit {
            scope: Scope::System,
            unit: UnitName::new("cups.service"),
            action: UnitAction::Restart,
            force: Force::Protected,
        };
        assert!(!protected_unit.matches_plan(&uc_restart));

        let user_unit = ActionTarget::Unit {
            scope: Scope::User,
            unit: UnitName::new("cups.service"),
            action: UnitAction::Restart,
            force: Force::None,
        };
        assert!(!user_unit.matches_plan(&uc_restart));

        // All non-ClickTarget variants return false against every plan
        let non_plan_targets = [
            ActionTarget::Printer {
                queue: QueueName::new("q"),
                action: PrinterAdmin::Remove,
            },
            ActionTarget::Printer {
                queue: QueueName::new("q"),
                action: PrinterAdmin::SetDefault,
            },
            ActionTarget::AddPrinter {
                queue: QueueName::new("q"),
                device_uri_digest: [0; 32],
            },
            ActionTarget::DiscoverWithCups,
            ActionTarget::CancelForeignJob(JobId(1)),
            ActionTarget::SnapshotDelete {
                config: ConfigName::new("root"),
                numbers: vec![SnapshotNo(1)],
            },
        ];
        for target in &non_plan_targets {
            for plan in [&pp_bal, &snap_root, &uc_restart] {
                assert!(
                    !target.matches_plan(plan),
                    "target={target:?} must never match"
                );
            }
        }
    }
}
