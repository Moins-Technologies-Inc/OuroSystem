//! Criterion 17 shared deny-list source check, bus-monitor helper tests, and hostile-input
//! `ConsoleCommand` golden cases (`OuroSystem#17`).

use std::fs;
use std::path::{Path, PathBuf};

use ouro_system::denylist::{BusCallRecord, BusScope, check_bus_call, scan_source_for_denylist};

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn bus_call(bus: BusScope, destination: &str, interface: &str, member: &str) -> BusCallRecord {
    BusCallRecord {
        bus,
        destination: destination.into(),
        interface: interface.into(),
        member: member.into(),
        user_owned_profile: false,
    }
}

#[test]
fn source_tree_contains_zero_denylisted_desktop_calls() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(!files.is_empty());

    let mut violations = Vec::new();
    for file in files {
        if file.file_name().and_then(|s| s.to_str()) == Some("denylist.rs") {
            continue;
        }
        let rel = file
            .strip_prefix(manifest_dir)
            .unwrap_or(&file)
            .display()
            .to_string();
        let text = fs::read_to_string(&file).expect("read src file");
        violations.extend(scan_source_for_denylist(&rel, &text));
    }

    assert!(
        violations.is_empty(),
        "Criterion 17 source deny-list violations found: {violations:?}"
    );
}

#[test]
fn source_denylist_scanner_flags_pkexec_nm_system_and_cups_tokens() {
    let forbidden_snippets = [
        (
            "org.freedesktop.policykit.exec",
            "let a = \"org.freedesktop.policykit.exec\";",
        ),
        ("/usr/bin/pkexec", "let b = \"/usr/bin/pkexec\";"),
        (
            "org.freedesktop.NetworkManager.settings.modify.system",
            "let c = \"org.freedesktop.NetworkManager.settings.modify.system\";",
        ),
        ("PrinterAdd", "let d = \"PrinterAdd\";"),
        ("PrinterSetShared", "let e = \"PrinterSetShared\";"),
        ("PrinterRename", "let f = \"PrinterRename\";"),
        ("ClassAdd", "let g = \"ClassAdd\";"),
        ("ClassDelete", "let h = \"ClassDelete\";"),
    ];
    for (token, line) in forbidden_snippets {
        let hits = scan_source_for_denylist("synthetic.rs", line);
        assert!(
            hits.iter().any(|v| v.detail == token),
            "expected source deny-list to flag {token:?}, got {hits:?}"
        );
    }

    // Comment lines are ignored by the source scanner.
    assert!(
        scan_source_for_denylist(
            "comments.rs",
            "// org.freedesktop.policykit.exec /usr/bin/pkexec org.freedesktop.NetworkManager.settings.modify.system"
        )
        .is_empty()
    );
}

#[test]
fn bus_monitor_denylist_blocks_risky_and_allows_low_calls() {
    // Allowed Low calls
    let allowed = [
        bus_call(
            BusScope::Session,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartUnit",
        ),
        bus_call(
            BusScope::Session,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Unit",
            "Start",
        ),
        bus_call(
            BusScope::Session,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Unit",
            "Restart",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "GetUnitFileState",
        ),
        bus_call(
            BusScope::System,
            "org.opensuse.CupsPkHelper.Mechanism",
            "org.opensuse.CupsPkHelper.Mechanism",
            "DevicesGet",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.UPower.PowerProfiles",
            "org.freedesktop.DBus.Properties",
            "Set",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.NetworkManager",
            "org.freedesktop.NetworkManager.Settings",
            "ListConnections",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.NetworkManager",
            "org.freedesktop.NetworkManager.Settings.Connection",
            "GetSettings",
        ),
    ];
    for rec in &allowed {
        assert!(
            check_bus_call(rec).is_ok(),
            "expected Low call to pass deny-list: {rec:?}"
        );
    }

    // Forbidden desktop calls
    let forbidden = [
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartUnit",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartTransientUnit",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "EnableUnitFilesWithFlags",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "Reload",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "SetEnvironment",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "ResetFailedUnit",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "RevertUnitFiles",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "SetDefaultTarget",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Manager",
            "AddDependencyUnitFiles",
        ),
        bus_call(
            BusScope::System,
            "org.freedesktop.machine1",
            "org.freedesktop.machine1.Manager",
            "OpenShell",
        ),
        bus_call(
            BusScope::System,
            "org.opensuse.CupsPkHelper.Mechanism",
            "org.opensuse.CupsPkHelper.Mechanism",
            "PrinterSetEnabled",
        ),
        bus_call(
            BusScope::System,
            "org.opensuse.CupsPkHelper.Mechanism",
            "org.opensuse.CupsPkHelper.Mechanism",
            "PrinterSetAcceptJobs",
        ),
        bus_call(
            BusScope::System,
            "org.opensuse.CupsPkHelper.Mechanism",
            "org.opensuse.CupsPkHelper.Mechanism",
            "PrinterSetDefault",
        ),
        bus_call(
            BusScope::System,
            "org.opensuse.CupsPkHelper.Mechanism",
            "org.opensuse.CupsPkHelper.Mechanism",
            "PrinterAdd",
        ),
        bus_call(
            BusScope::System,
            "org.opensuse.CupsPkHelper.Mechanism",
            "org.opensuse.CupsPkHelper.Mechanism",
            "PrinterDelete",
        ),
        bus_call(
            BusScope::System,
            "org.opensuse.CupsPkHelper.Mechanism",
            "org.opensuse.CupsPkHelper.Mechanism",
            "ServerSetSettings",
        ),
    ];
    for rec in &forbidden {
        assert!(
            check_bus_call(rec).is_err(),
            "expected deny-list violation for: {rec:?}"
        );
    }
}

#[test]
fn systemd_unit_and_service_system_bus_mutations_are_denied() {
    for member in [
        "Start",
        "Stop",
        "Restart",
        "ReloadOrRestart",
        "ReloadOrTryRestart",
        "TryRestart",
        "Kill",
        "SetProperties",
        "ResetFailed",
        "Clean",
        "Freeze",
        "Thaw",
    ] {
        let unit_rec = bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Unit",
            member,
        );
        let err = check_bus_call(&unit_rec)
            .expect_err("system-bus org.freedesktop.systemd1.Unit mutation must be rejected");
        assert_eq!(err.rule, "systemd-system-denylist");
        assert_eq!(err.detail, member);

        let svc_rec = bus_call(
            BusScope::System,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Service",
            member,
        );
        assert!(
            check_bus_call(&svc_rec).is_err(),
            "system-bus org.freedesktop.systemd1.Service.{member} must be rejected"
        );

        let session_unit_rec = bus_call(
            BusScope::Session,
            "org.freedesktop.systemd1",
            "org.freedesktop.systemd1.Unit",
            member,
        );
        assert!(
            check_bus_call(&session_unit_rec).is_ok(),
            "session-bus org.freedesktop.systemd1.Unit.{member} must remain allowed"
        );
    }

    let readonly = bus_call(
        BusScope::System,
        "org.freedesktop.systemd1",
        "org.freedesktop.systemd1.Manager",
        "GetUnitFileState",
    );
    assert!(check_bus_call(&readonly).is_ok());
}

#[test]
fn networkmanager_system_profile_mutations_denied_unless_user_scoped() {
    let settings_members = ["AddConnection", "AddConnection2", "AddConnectionUnsaved"];
    let connection_members = ["Update", "Update2", "UpdateUnsaved", "Delete"];

    for (interface, members) in [
        (
            "org.freedesktop.NetworkManager.Settings",
            settings_members.as_slice(),
        ),
        (
            "org.freedesktop.NetworkManager.Settings.Connection",
            connection_members.as_slice(),
        ),
    ] {
        for &member in members {
            let system_unscoped = bus_call(
                BusScope::System,
                "org.freedesktop.NetworkManager",
                interface,
                member,
            );
            let err = check_bus_call(&system_unscoped)
                .expect_err("unscoped NetworkManager system-profile mutation must be rejected");
            assert_eq!(err.rule, "networkmanager-system-settings-denylist");
            assert_eq!(err.detail, member);

            let unique_dest_unscoped = bus_call(BusScope::System, ":1.42", interface, member);
            assert!(
                check_bus_call(&unique_dest_unscoped).is_err(),
                "unique-destination {interface}.{member} without user: scope must be rejected"
            );

            let mut user_scoped = system_unscoped.clone();
            user_scoped.user_owned_profile = true;
            assert!(
                check_bus_call(&user_scoped).is_ok(),
                "user-owned profile mutation {interface}.{member} must be allowed"
            );
        }
    }
}

#[cfg(feature = "confirm")]
#[test]
fn console_command_hostile_input_golden_cases() {
    use ouro_privileged_client::console::{ConsoleProgram, ConsoleToken, console_command};
    use ouro_system::ConsoleCommand;

    // Valid golden lines
    let valid_systemctl = console_command(
        ConsoleProgram::Systemctl,
        &[
            ConsoleToken::flag(ConsoleProgram::Systemctl, "try-restart").expect("flag"),
            ConsoleToken::unit_name("cups.service").expect("unit"),
        ],
    )
    .map(ConsoleCommand::from_console_line)
    .expect("valid systemctl");
    assert_eq!(
        valid_systemctl.as_str(),
        "/usr/bin/systemctl try-restart cups.service"
    );

    let valid_nmcli = console_command(
        ConsoleProgram::Nmcli,
        &[
            ConsoleToken::flag(ConsoleProgram::Nmcli, "connection").expect("flag"),
            ConsoleToken::flag(ConsoleProgram::Nmcli, "delete").expect("flag"),
            ConsoleToken::flag(ConsoleProgram::Nmcli, "uuid").expect("flag"),
            ConsoleToken::nm_uuid("550e8400-e29b-41d4-a716-446655440000").expect("uuid"),
        ],
    )
    .map(ConsoleCommand::from_console_line)
    .expect("valid nmcli");
    assert_eq!(
        valid_nmcli.as_str(),
        "/usr/bin/nmcli connection delete uuid 550e8400-e29b-41d4-a716-446655440000"
    );

    let valid_lpadmin = console_command(
        ConsoleProgram::Lpadmin,
        &[
            ConsoleToken::flag(ConsoleProgram::Lpadmin, "-x").expect("flag"),
            ConsoleToken::queue_name("Office_Laser").expect("queue"),
        ],
    )
    .map(ConsoleCommand::from_console_line)
    .expect("valid lpadmin");
    assert_eq!(valid_lpadmin.as_str(), "/usr/bin/lpadmin -x Office_Laser");

    // Hostile unit names, queue names, UUIDs, and device URIs MUST yield None
    let hostile_inputs = [
        "cups.service;id",
        "cups.service&id",
        "$(id).service",
        "a'b.service",
        "a\"b.service",
        "bad unit.service",
        "dev-mapper-crypt\\x2droot.service",
        "caf\u{00e9}.service",
        "-evil.service",
        "ipp://printer.local:631/ipp/print?a=1&b=%20",
    ];
    for hostile in hostile_inputs {
        assert!(
            ConsoleToken::unit_name(hostile).is_none(),
            "hostile unit name must be rejected: {hostile:?}"
        );
        assert!(
            ConsoleToken::queue_name(hostile).is_none(),
            "hostile queue name must be rejected: {hostile:?}"
        );
        assert!(
            ConsoleToken::nm_uuid(hostile).is_none(),
            "hostile nm_uuid must be rejected: {hostile:?}"
        );
    }

    // Cross-program flag smuggling must yield None
    let wrong_flag = ConsoleToken::flag(ConsoleProgram::Systemctl, "enable").expect("flag");
    assert!(console_command(ConsoleProgram::Lpadmin, &[wrong_flag]).is_none());
}
