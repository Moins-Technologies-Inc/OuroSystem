//! Criterion 17 desktop deny-list: forbidden D-Bus methods and source-tree checks (`CORE-012`).
//!
//! No desktop code path in `ouro-system` may invoke systemd `manage-units`, `manage-unit-files`,
//! `set-environment`, or `reload-daemon` on the system bus; `machine1` shell/login methods;
//! `pkexec` (`org.freedesktop.policykit.exec`); NetworkManager `settings.modify.system`; or
//! `cups-pk-helper` queue-editing/server-settings actions.

/// Bus scope for a recorded D-Bus method call.
///
/// ```
/// use ouro_system::denylist::BusScope;
///
/// assert_ne!(BusScope::System, BusScope::Session);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BusScope {
    /// System bus (`BusKind::System`).
    System,
    /// User session bus (`BusKind::Session`).
    Session,
}

/// Recorded outgoing D-Bus method call checked against the Criterion 17 deny-list.
///
/// ```
/// use ouro_system::denylist::{BusCallRecord, BusScope, check_bus_call};
///
/// let call = BusCallRecord {
///     bus: BusScope::System,
///     destination: "org.freedesktop.systemd1".into(),
///     interface: "org.freedesktop.systemd1.Manager".into(),
///     member: "GetUnitFileState".into(),
///     user_owned_profile: false,
/// };
/// assert!(check_bus_call(&call).is_ok());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusCallRecord {
    /// Which bus the call targeted.
    pub bus: BusScope,
    /// Well-known or unique destination name.
    pub destination: String,
    /// Target D-Bus interface name.
    pub interface: String,
    /// Target D-Bus method member name.
    pub member: String,
    /// Whether a NetworkManager settings mutation is scoped to a user-owned profile
    /// (`connection.permissions` containing a `user:` entry).
    ///
    /// Fail-closed: set to `false` unless the caller verified that the NetworkManager profile
    /// is restricted to a `user:` permission; unscoped system-bus NetworkManager settings
    /// mutations are rejected by [`check_bus_call`].
    pub user_owned_profile: bool,
}

/// A Criterion 17 deny-list violation found in a bus trace or source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyViolation {
    /// Source file path or bus destination/interface.
    pub location: String,
    /// Short rule identifier.
    pub rule: &'static str,
    /// Offending token or member name.
    pub detail: String,
}

/// System-bus `org.freedesktop.systemd1` members forbidden from desktop `ouro-system`
/// (`manage-units`, `manage-unit-files`, `set-environment`, `reload-daemon`), covering
/// `Manager`, `Unit`, and `Service` interfaces.
pub const SYSTEMD_SYSTEM_DENY_MEMBERS: &[&str] = &[
    "Start",
    "Stop",
    "Restart",
    "ReloadOrRestart",
    "ReloadOrTryRestart",
    "TryRestart",
    "Kill",
    "SetProperties",
    "ResetFailed",
    "ResetFailedUnit",
    "Clean",
    "Freeze",
    "Thaw",
    "StartUnit",
    "StartUnitReplace",
    "StopUnit",
    "RestartUnit",
    "ReloadUnit",
    "ReloadOrRestartUnit",
    "ReloadOrTryRestartUnit",
    "TryRestartUnit",
    "KillUnit",
    "StartTransientUnit",
    "SetUnitProperties",
    "BindMount",
    "MountImage",
    "EnableUnitFiles",
    "EnableUnitFilesWithFlags",
    "DisableUnitFiles",
    "DisableUnitFilesWithFlags",
    "ReenableUnitFiles",
    "LinkUnitFiles",
    "PresetUnitFiles",
    "PresetUnitFilesWithFlags",
    "MaskUnitFiles",
    "UnmaskUnitFiles",
    "RevertUnitFiles",
    "SetDefaultTarget",
    "AddDependencyUnitFiles",
    "SetEnvironment",
    "UnsetEnvironment",
    "UnsetAndSetEnvironment",
    "Reload",
    "Reexecute",
];

/// `org.freedesktop.machine1` shell and login members forbidden from desktop `ouro-system`.
pub const MACHINE1_DENY_MEMBERS: &[&str] = &[
    "OpenShell",
    "OpenLogin",
    "OpenMachineShell",
    "OpenMachineLogin",
];

/// `org.freedesktop.NetworkManager.Settings` methods that mutate system-wide profiles unless
/// scoped to a user-owned profile (`user:` permission).
pub const NM_SETTINGS_DENY_MEMBERS: &[&str] =
    &["AddConnection", "AddConnection2", "AddConnectionUnsaved"];

/// `org.freedesktop.NetworkManager.Settings.Connection` methods that mutate system-wide
/// profiles unless scoped to a user-owned profile (`user:` permission).
pub const NM_CONNECTION_DENY_MEMBERS: &[&str] = &["Update", "Update2", "UpdateUnsaved", "Delete"];

/// `org.opensuse.CupsPkHelper.Mechanism` queue-editing and server-settings members forbidden
/// from desktop `ouro-system` (round 7/8, RE7-A S1).
pub const CUPS_PK_HELPER_DENY_MEMBERS: &[&str] = &[
    "PrinterAdd",
    "PrinterAddWithPpdFile",
    "PrinterAddOptionDefault",
    "PrinterDelete",
    "PrinterSetDevice",
    "PrinterSetShared",
    "PrinterSetInfo",
    "PrinterSetLocation",
    "PrinterRename",
    "PrinterSetEnabled",
    "PrinterSetAcceptJobs",
    "PrinterSetDefault",
    "ClassAdd",
    "ClassDelete",
    "ClassSetUsersAllowed",
    "ClassSetUsersDenied",
    "ServerSetSettings",
];

/// Forbidden tokens that must never appear in `ouro-system` non-denylist source code
/// (Criterion 17 source check).
pub const FORBIDDEN_SOURCE_TOKENS: &[&str] = &[
    "org.freedesktop.policykit.exec",
    "/usr/bin/pkexec",
    "org.freedesktop.systemd1.manage-units",
    "org.freedesktop.systemd1.manage-unit-files",
    "org.freedesktop.systemd1.set-environment",
    "org.freedesktop.systemd1.reload-daemon",
    "org.freedesktop.machine1",
    "org.freedesktop.NetworkManager.settings.modify.system",
    "StartTransientUnit",
    "SetUnitProperties",
    "PrinterAdd",
    "PrinterAddWithPpdFile",
    "PrinterDelete",
    "PrinterSetDevice",
    "PrinterSetShared",
    "PrinterRename",
    "PrinterSetEnabled",
    "PrinterSetAcceptJobs",
    "PrinterSetDefault",
    "ClassAdd",
    "ClassDelete",
    "ServerSetSettings",
];

/// Validate one recorded D-Bus call against the Criterion 17 desktop deny-list.
///
/// ```
/// use ouro_system::denylist::{BusCallRecord, BusScope, check_bus_call};
///
/// let bad = BusCallRecord {
///     bus: BusScope::System,
///     destination: "org.freedesktop.systemd1".into(),
///     interface: "org.freedesktop.systemd1.Manager".into(),
///     member: "StartTransientUnit".into(),
///     user_owned_profile: false,
/// };
/// assert!(check_bus_call(&bad).is_err());
/// ```
pub fn check_bus_call(call: &BusCallRecord) -> Result<(), DenyViolation> {
    if call.bus == BusScope::System
        && (call.destination == "org.freedesktop.systemd1"
            || call.interface.starts_with("org.freedesktop.systemd1."))
        && SYSTEMD_SYSTEM_DENY_MEMBERS.contains(&call.member.as_str())
    {
        return Err(DenyViolation {
            location: format!("{}:{}", call.destination, call.interface),
            rule: "systemd-system-denylist",
            detail: call.member.clone(),
        });
    }

    if (call.destination == "org.freedesktop.machine1"
        || call.interface.starts_with("org.freedesktop.machine1"))
        && MACHINE1_DENY_MEMBERS.contains(&call.member.as_str())
    {
        return Err(DenyViolation {
            location: format!("{}:{}", call.destination, call.interface),
            rule: "machine1-denylist",
            detail: call.member.clone(),
        });
    }

    let is_nm_settings = call.interface == "org.freedesktop.NetworkManager.Settings"
        || (call.destination == "org.freedesktop.NetworkManager" && call.interface.is_empty());
    let is_nm_connection = call.interface == "org.freedesktop.NetworkManager.Settings.Connection"
        || (call.destination == "org.freedesktop.NetworkManager" && call.interface.is_empty());
    if call.bus == BusScope::System
        && !call.user_owned_profile
        && ((is_nm_settings && NM_SETTINGS_DENY_MEMBERS.contains(&call.member.as_str()))
            || (is_nm_connection && NM_CONNECTION_DENY_MEMBERS.contains(&call.member.as_str())))
    {
        return Err(DenyViolation {
            location: format!("{}:{}", call.destination, call.interface),
            rule: "networkmanager-system-settings-denylist",
            detail: call.member.clone(),
        });
    }

    if (call.destination == "org.opensuse.CupsPkHelper.Mechanism"
        || call.interface == "org.opensuse.CupsPkHelper.Mechanism")
        && CUPS_PK_HELPER_DENY_MEMBERS.contains(&call.member.as_str())
    {
        return Err(DenyViolation {
            location: format!("{}:{}", call.destination, call.interface),
            rule: "cups-pk-helper-denylist",
            detail: call.member.clone(),
        });
    }

    Ok(())
}

/// Scan a Rust source file for Criterion 17 forbidden desktop calls (ignoring `//` comments).
///
/// ```
/// use ouro_system::denylist::scan_source_for_denylist;
///
/// assert!(scan_source_for_denylist("clean.rs", "fn ok() {}").is_empty());
/// assert!(!scan_source_for_denylist("bad.rs", "let p = \"/usr/bin/pkexec\";").is_empty());
/// ```
#[must_use]
pub fn scan_source_for_denylist(path: &str, text: &str) -> Vec<DenyViolation> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let code = strip_line_comment(line);
        if code.trim().is_empty() {
            continue;
        }
        for &token in FORBIDDEN_SOURCE_TOKENS {
            if code.contains(token) {
                out.push(DenyViolation {
                    location: format!("{path}:{}", idx + 1),
                    rule: "criterion17-source-denylist",
                    detail: token.to_owned(),
                });
            }
        }
    }
    out
}

fn strip_line_comment(line: &str) -> &str {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") { "" } else { line }
}
