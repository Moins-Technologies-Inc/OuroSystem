//! Unit tests for `CORE-012g` Slice 1 (`OuroSystem#18`):
//! unit-name validator (ported OuroManagement cases), systemd bus-path escaping (`_xx`),
//! state parsing (unknown future states preserved raw), pre-call refusal table,
//! `JobResult` mapping, and `system.services.*` config defaults/validation.

#![cfg(feature = "services")]

use ouro_config::Section;
use ouro_system::services::{
    ActiveState, Enablement, Force, JobKind, JobResult, LoadState, UnitAction, UnitName,
    UnitRefusal, UnitSummary, UnitType, check_action_refusal, escape_unit_object_path,
    matches_protected_glob, unescape_unit_object_path, validate_action_unit_name,
    validate_unit_name,
};
use ouro_system::{ServicesConfig, ServicesWatchMode, SystemConfig, SystemError};

#[test]
fn accepts_only_safe_explicit_service_unit_names() {
    for valid in [
        "nginx.service",
        "foo-bar_baz.service",
        "foo@instance.service",
        "getty@tty1.service",
        "dbus-broker.service",
        "a.service",
        "org.example.app.service",
        "foo:bar@1:2.service",
    ] {
        assert!(
            validate_action_unit_name(valid).is_ok(),
            "{valid:?} should be valid"
        );
    }

    let longest = format!("{}.service", "a".repeat(247));
    assert_eq!(longest.len(), 255);
    assert!(validate_action_unit_name(&longest).is_ok());

    for invalid in [
        "",
        "nginx",
        "nginx.socket",
        "-n.service",
        "--now",
        "nginx.service --now",
        "nginx.service;reboot",
        "/usr/bin/nginx.service",
        "../nginx.service",
        "foo/bar.service",
        r"foo\x2dbar.service",
        "systemd-fsck@dev-disk-by\\x2duuid-1234.service",
        "foo@.service",
        "@foo.service",
        "foo@@bar.service",
        "foo..service",
        "foo..bar.service",
        "foo.@bar.service",
        "nginx.service\n",
        "nginx.service ",
        " nginx.service",
        "\tnginx.service",
        ".hidden.service",
        "nginx$(id).service",
        "nginx|cat.service",
        "nginx\0.service",
    ] {
        assert!(
            matches!(
                validate_action_unit_name(invalid),
                Err(SystemError::Invalid {
                    what: "services",
                    field: "unit"
                })
            ),
            "{invalid:?} should be rejected"
        );
    }

    let too_long = format!("{}.service", "a".repeat(248));
    assert_eq!(too_long.len(), 256);
    assert!(validate_action_unit_name(&too_long).is_err());

    // Multi-type validation accepts configured types and rejects unlisted ones.
    assert!(validate_unit_name("backup.timer", &[UnitType::Service, UnitType::Timer]).is_ok());
    assert!(validate_unit_name("backup.timer", &[UnitType::Service]).is_err());
    assert!(UnitName::parse("pipewire.service").is_ok());
    assert!(UnitName::parse("bad unit.service").is_err());
}

#[test]
fn bus_path_escaping_matches_systemd_fixtures_and_round_trips() {
    let fixtures = [
        (
            "dbus-broker.service",
            "/org/freedesktop/systemd1/unit/dbus_2dbroker_2eservice",
        ),
        (
            "systemd-journald.service",
            "/org/freedesktop/systemd1/unit/systemd_2djournald_2eservice",
        ),
        (
            "getty@tty1.service",
            "/org/freedesktop/systemd1/unit/getty_40tty1_2eservice",
        ),
        (
            "foo_bar.service",
            "/org/freedesktop/systemd1/unit/foo_5fbar_2eservice",
        ),
        (
            "systemd-fsck@dev-disk-by\\x2duuid-1234.service",
            "/org/freedesktop/systemd1/unit/systemd_2dfsck_40dev_2ddisk_2dby_5cx2duuid_2d1234_2eservice",
        ),
        ("-.mount", "/org/freedesktop/systemd1/unit/_2d_2emount"),
    ];
    for (unit, expected_path) in fixtures {
        let escaped = escape_unit_object_path(unit);
        assert_eq!(escaped, expected_path, "escape mismatch for {unit}");
        assert_eq!(
            unescape_unit_object_path(&escaped).as_deref(),
            Some(unit),
            "unescape round-trip mismatch for {unit}"
        );
    }

    // Invalid object paths must return None without panicking.
    for bad in [
        "",
        "/org/freedesktop/systemd1/unit/",
        "/wrong/prefix/foo",
        "/org/freedesktop/systemd1/unit/foo_2",
        "/org/freedesktop/systemd1/unit/foo_zz",
        "/org/freedesktop/systemd1/unit/foo_ff",
    ] {
        assert!(
            unescape_unit_object_path(bad).is_none(),
            "expected None for {bad:?}"
        );
    }
}

#[test]
fn state_and_job_result_parsing_preserves_unknown_future_values() {
    assert_eq!(LoadState::parse("loaded"), LoadState::Loaded);
    assert_eq!(LoadState::parse("not-found"), LoadState::NotFound);
    assert_eq!(LoadState::parse("masked"), LoadState::Masked);
    assert_eq!(LoadState::parse("error"), LoadState::Error);
    assert_eq!(LoadState::parse("stub"), LoadState::Stub);
    assert_eq!(
        LoadState::parse("future-load"),
        LoadState::Other("future-load".into())
    );

    assert_eq!(ActiveState::parse("active"), ActiveState::Active);
    assert_eq!(ActiveState::parse("reloading"), ActiveState::Reloading);
    assert_eq!(ActiveState::parse("inactive"), ActiveState::Inactive);
    assert_eq!(ActiveState::parse("failed"), ActiveState::Failed);
    assert_eq!(ActiveState::parse("activating"), ActiveState::Activating);
    assert_eq!(
        ActiveState::parse("deactivating"),
        ActiveState::Deactivating
    );
    assert_eq!(ActiveState::parse("maintenance"), ActiveState::Maintenance);
    assert_eq!(ActiveState::parse("refreshing"), ActiveState::Refreshing);
    assert_eq!(
        ActiveState::parse("quantum-superposition"),
        ActiveState::Other("quantum-superposition".into())
    );

    assert_eq!(Enablement::parse("enabled"), Enablement::Enabled);
    assert_eq!(
        Enablement::parse("enabled-runtime"),
        Enablement::EnabledRuntime
    );
    assert_eq!(Enablement::parse("disabled"), Enablement::Disabled);
    assert_eq!(Enablement::parse("static"), Enablement::Static);
    assert_eq!(Enablement::parse("indirect"), Enablement::Indirect);
    assert_eq!(Enablement::parse("masked"), Enablement::Masked);
    assert_eq!(
        Enablement::parse("masked-runtime"),
        Enablement::MaskedRuntime
    );
    assert_eq!(Enablement::parse("generated"), Enablement::Generated);
    assert_eq!(Enablement::parse("transient"), Enablement::Transient);
    assert_eq!(Enablement::parse("alias"), Enablement::Alias);
    assert_eq!(
        Enablement::parse("future-enable"),
        Enablement::Other("future-enable".into())
    );

    assert_eq!(JobKind::parse("start"), JobKind::Start);
    assert_eq!(JobKind::parse("stop"), JobKind::Stop);
    assert_eq!(JobKind::parse("restart"), JobKind::Restart);
    assert_eq!(JobKind::parse("reload"), JobKind::Reload);
    assert_eq!(
        JobKind::parse("try-restart"),
        JobKind::Other("try-restart".into())
    );

    assert_eq!(JobResult::parse("canceled"), JobResult::Canceled);
    assert_eq!(JobResult::parse("timeout"), JobResult::Timeout);
    assert_eq!(JobResult::parse("failed"), JobResult::Failed);
    assert_eq!(JobResult::parse("dependency"), JobResult::Dependency);
    assert_eq!(JobResult::parse("skipped"), JobResult::Skipped);
    assert_eq!(
        JobResult::parse("start-limit-hit"),
        JobResult::Other("start-limit-hit".into())
    );
}

fn summary_with(
    name: &str,
    load: LoadState,
    active: ActiveState,
    enablement: Option<Enablement>,
) -> UnitSummary {
    UnitSummary {
        name: name.into(),
        description: "Test unit".to_owned(),
        load,
        active,
        sub: "running".into(),
        enablement,
        job: None,
    }
}

#[test]
fn refusal_table_enforces_masked_static_generated_transient_and_protected() {
    let cfg = ServicesConfig::default();
    let protected = cfg.protected();

    assert!(matches_protected_glob(
        "dbus-broker.service",
        "dbus*.service"
    ));
    assert!(matches_protected_glob(
        "systemd-logind.service",
        "systemd-*.service"
    ));
    assert!(matches_protected_glob(
        "user@1000.service",
        "user@*.service"
    ));
    assert!(!matches_protected_glob("nginx.service", "dbus*.service"));

    // Protected unit refuses Stop, Restart, TryRestart, Disable when Force::None.
    let prot = summary_with(
        "dbus-broker.service",
        LoadState::Loaded,
        ActiveState::Active,
        Some(Enablement::Enabled),
    );
    for action in [
        UnitAction::Stop,
        UnitAction::Restart,
        UnitAction::TryRestart,
        UnitAction::Disable,
    ] {
        assert_eq!(
            check_action_refusal(&prot, action, Force::None, protected),
            Err(UnitRefusal::Protected),
            "expected Protected refusal for {action:?}"
        );
        assert!(
            check_action_refusal(&prot, action, Force::Protected, protected).is_ok(),
            "Force::Protected must clear protected refusal for {action:?}"
        );
    }
    // Start and Enable are not refused solely for being protected.
    assert!(check_action_refusal(&prot, UnitAction::Start, Force::None, protected).is_ok());
    assert!(check_action_refusal(&prot, UnitAction::Enable, Force::None, protected).is_ok());

    // Masked unit refused for every action.
    let masked = summary_with(
        "demo.service",
        LoadState::Masked,
        ActiveState::Inactive,
        Some(Enablement::Masked),
    );
    for action in [
        UnitAction::Start,
        UnitAction::Stop,
        UnitAction::Restart,
        UnitAction::TryRestart,
        UnitAction::Enable,
        UnitAction::Disable,
    ] {
        assert_eq!(
            check_action_refusal(&masked, action, Force::None, protected),
            Err(UnitRefusal::Masked)
        );
    }

    // Static / Generated / Transient units refuse Enable and Disable, allow Start/Stop.
    for state in [
        Enablement::Static,
        Enablement::Generated,
        Enablement::Transient,
    ] {
        let u = summary_with(
            "demo.service",
            LoadState::Loaded,
            ActiveState::Inactive,
            Some(state),
        );
        assert_eq!(
            check_action_refusal(&u, UnitAction::Enable, Force::None, protected),
            Err(UnitRefusal::UnmodifiableEnablement)
        );
        assert_eq!(
            check_action_refusal(&u, UnitAction::Disable, Force::None, protected),
            Err(UnitRefusal::UnmodifiableEnablement)
        );
        assert!(check_action_refusal(&u, UnitAction::Start, Force::None, protected).is_ok());
    }

    // Transient active states refuse actions until settled.
    for active in [
        ActiveState::Activating,
        ActiveState::Deactivating,
        ActiveState::Reloading,
        ActiveState::Maintenance,
    ] {
        let u = summary_with(
            "demo.service",
            LoadState::Loaded,
            active,
            Some(Enablement::Enabled),
        );
        assert_eq!(
            check_action_refusal(&u, UnitAction::Start, Force::None, protected),
            Err(UnitRefusal::TransientState)
        );
    }
}

#[test]
fn services_config_defaults_and_validation_match_plan() {
    let cfg = SystemConfig::default();
    let svc = cfg.services();
    assert_eq!(svc.unit_types(), &["service".to_owned()]);
    assert_eq!(
        svc.scopes_mutable(),
        &["user".to_owned(), "system".to_owned()]
    );
    assert!(svc.protected().iter().any(|p| p == "dbus*.service"));
    assert!(svc.protected().iter().any(|p| p == "systemd-*.service"));
    assert!(svc.protected().iter().any(|p| p == "user@*.service"));
    assert!(
        svc.protected()
            .iter()
            .any(|p| p == "ouro-privileged.service")
    );
    assert_eq!(*svc.job_timeout_ms(), 90_000);
    assert!(*svc.reload_after_enablement());
    assert_eq!(*svc.watch_mode(), ServicesWatchMode::List);
    assert_eq!(*svc.max_units(), 2_048);

    let mut errs = Vec::new();
    cfg.validate(&mut errs);
    assert!(errs.is_empty(), "default config must validate: {errs:?}");
}
