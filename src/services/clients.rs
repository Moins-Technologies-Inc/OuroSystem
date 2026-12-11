//! `ouro-ipc` `sync_client!` proxies for `org.freedesktop.systemd1.Manager` and allow-listed
//! `org.freedesktop.systemd1.Unit` properties ONLY (`CORE-012g` Slice 1).
//!
//! Every call carries `NO_AUTO_START` and `CacheProperties::No`. This module NEVER queries
//! `org.freedesktop.systemd1.Service` or `Environment`/`ExecStart` properties.

use ouro_ipc::{Props, Target};
use zbus::OwnedObjectPath;

use crate::dbus::get_all_retry;
use crate::error::SystemError;

/// systemd well-known D-Bus service name (same on both system and session buses).
pub const SYSTEMD_DEST: &str = "org.freedesktop.systemd1";
/// systemd manager object path.
pub const SYSTEMD_MANAGER_PATH: &str = "/org/freedesktop/systemd1";
/// systemd manager interface name.
pub const SYSTEMD_MANAGER_IFACE: &str = "org.freedesktop.systemd1.Manager";
/// systemd unit interface name (the ONLY unit interface ever queried by this crate).
pub const SYSTEMD_UNIT_IFACE: &str = "org.freedesktop.systemd1.Unit";
/// systemd unit object path prefix.
pub const SYSTEMD_UNIT_PATH_PREFIX: &str = "/org/freedesktop/systemd1/unit/";

/// Raw row returned by `org.freedesktop.systemd1.Manager.ListUnitsByPatterns`.
pub type RawListedUnit = (
    String,
    String,
    String,
    String,
    String,
    String,
    OwnedObjectPath,
    u32,
    String,
    OwnedObjectPath,
);

/// Raw row returned by `org.freedesktop.systemd1.Manager.ListUnitFilesByPatterns`.
pub type RawUnitFile = (String, String);

/// Raw symlink change tuple returned by `EnableUnitFilesWithFlags` / `DisableUnitFilesWithFlags`.
pub type RawLinkChange = (String, String, String);

ouro_ipc::sync_client! {
    /// systemd `org.freedesktop.systemd1.Manager` client (`NO_AUTO_START`, `CacheProperties::No`).
    ///
    /// Works identically with either the system bus or user session bus (`Bus` passed at construction).
    pub struct SystemdManagerClient on System,
        dest = "org.freedesktop.systemd1",
        path = "/org/freedesktop/systemd1",
        iface = "org.freedesktop.systemd1.Manager",
        what = "services";
    fn list_units_by_patterns = "ListUnitsByPatterns"(states: Vec<String>, patterns: Vec<String>) -> Vec<RawListedUnit>;
    fn list_unit_files_by_patterns = "ListUnitFilesByPatterns"(states: Vec<String>, patterns: Vec<String>) -> Vec<RawUnitFile>;
    fn get_unit = "GetUnit"(name: &str) -> OwnedObjectPath;
    fn load_unit = "LoadUnit"(name: &str) -> OwnedObjectPath;
    fn get_unit_file_state = "GetUnitFileState"(file: &str) -> String;
    fn start_unit = "StartUnit"(name: &str, mode: &str) -> OwnedObjectPath;
    fn stop_unit = "StopUnit"(name: &str, mode: &str) -> OwnedObjectPath;
    fn restart_unit = "RestartUnit"(name: &str, mode: &str) -> OwnedObjectPath;
    fn try_restart_unit = "TryRestartUnit"(name: &str, mode: &str) -> OwnedObjectPath;
    fn enable_unit_files_with_flags = "EnableUnitFilesWithFlags"(files: Vec<String>, flags: u64) -> (bool, Vec<RawLinkChange>);
    fn disable_unit_files_with_flags = "DisableUnitFilesWithFlags"(files: Vec<String>, flags: u64) -> Vec<RawLinkChange>;
    fn reload = "Reload"() -> ();
    fn subscribe = "Subscribe"() -> ();
    fn unsubscribe = "Unsubscribe"() -> ();
}

ouro_ipc::sync_client! {
    /// Allow-listed `org.freedesktop.systemd1.Unit` client (`NO_AUTO_START`, `CacheProperties::No`).
    ///
    /// Exposes ONLY safe unit metadata properties; never queries `.Service`, `Environment`,
    /// or `ExecStart`.
    pub struct SystemdUnitClient on System,
        dest = "org.freedesktop.systemd1",
        path = "/org/freedesktop/systemd1/unit/placeholder",
        iface = "org.freedesktop.systemd1.Unit",
        what = "services";
    prop id = "Id": String [ro];
    prop description = "Description": String [ro];
    prop load_state = "LoadState": String [ro];
    prop active_state = "ActiveState": String [ro];
    prop sub_state = "SubState": String [ro];
    prop unit_file_state = "UnitFileState": String [ro];
    prop fragment_path = "FragmentPath": String [ro];
    prop active_enter_timestamp = "ActiveEnterTimestamp": u64 [ro];
    prop can_start = "CanStart": bool [ro];
    prop can_stop = "CanStop": bool [ro];
}

impl SystemdUnitClient {
    /// Read all allow-listed properties of `org.freedesktop.systemd1.Unit` at a dynamic unit
    /// object path using `GetAll` (`NO_AUTO_START`, `CacheProperties::No`, retried `retries`
    /// times on timeout).
    pub fn get_all_at(&self, path: &str, retries: u8) -> Result<Props, SystemError> {
        let target = Target {
            dest: SYSTEMD_DEST,
            path,
            iface: SYSTEMD_UNIT_IFACE,
            what: "services",
        };
        get_all_retry(self.bus(), &target, retries)
    }
}
