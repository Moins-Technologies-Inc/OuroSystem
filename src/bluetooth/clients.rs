//! Raw `zbus` / `ouro-ipc` `sync_client!` proxies for BlueZ D-Bus interfaces (`CORE-012b`).
//!
//! Every proxy runs on the shared system [`ouro_ipc::Bus`] with `NO_AUTO_START` and
//! `CacheProperties::No`. No `bluer`, no `tokio` runtime creation, and zero `the kernel rfkill device` writes.

use ouro_ipc::{CallOpts, IpcError, Props, Target};
use zbus::OwnedObjectPath;

use crate::bluetooth::model::ManagedObjects;
use crate::error::{DeniedReason, SystemError};

/// BlueZ well-known D-Bus service name.
pub const BLUEZ_DEST: &str = "org.bluez";
/// BlueZ `ObjectManager` root path.
pub const BLUEZ_OM_PATH: &str = "/";
/// D-Bus `ObjectManager` interface name.
pub const OBJECT_MANAGER_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
/// BlueZ `Adapter1` interface name.
pub const ADAPTER1_IFACE: &str = "org.bluez.Adapter1";
/// BlueZ `Device1` interface name.
pub const DEVICE1_IFACE: &str = "org.bluez.Device1";
/// BlueZ `Battery1` interface name.
pub const BATTERY1_IFACE: &str = "org.bluez.Battery1";

ouro_ipc::sync_client! {
    /// BlueZ `org.freedesktop.DBus.ObjectManager` client at `/` (`NO_AUTO_START`, uncached).
    pub struct BluezObjectManagerClient on System,
        dest = "org.bluez",
        path = "/",
        iface = "org.freedesktop.DBus.ObjectManager",
        what = "bluetooth";
    fn get_managed_objects = "GetManagedObjects"() -> ManagedObjects;
}

ouro_ipc::sync_client! {
    /// BlueZ `org.bluez.Adapter1` client (`NO_AUTO_START`, `CacheProperties::No`).
    pub struct BluezAdapter1Client on System,
        dest = "org.bluez",
        path = "/org/bluez/hci0",
        iface = "org.bluez.Adapter1",
        what = "bluetooth";
    prop powered = "Powered": bool [rw, set_powered];
    prop power_state = "PowerState": String [ro];
    prop discovering = "Discovering": bool [ro];
    fn set_discovery_filter = "SetDiscoveryFilter"(filter: Props) -> ();
    fn start_discovery = "StartDiscovery"() -> ();
    fn stop_discovery = "StopDiscovery"() -> ();
    fn remove_device = "RemoveDevice"(device: OwnedObjectPath) -> ();
}

impl BluezAdapter1Client {
    fn target_at<'a>(path: &'a str) -> Target<'a> {
        Target {
            path,
            ..Self::TARGET
        }
    }

    /// Write `Adapter1.Powered` at a dynamic adapter object path (no retry, `NO_AUTO_START`).
    pub fn set_powered_at(&self, path: &str, on: bool, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().set_prop(&target, "Powered", on, opts)
    }

    /// Call `Adapter1.SetDiscoveryFilter` at a dynamic adapter object path.
    pub fn set_discovery_filter_at(
        &self,
        path: &str,
        filter: &Props,
        opts: CallOpts,
    ) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus()
            .call(&target, "SetDiscoveryFilter", &(filter,), opts)
    }

    /// Call `Adapter1.StartDiscovery` at a dynamic adapter object path.
    pub fn start_discovery_at(&self, path: &str, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "StartDiscovery", &(), opts)
    }

    /// Call `Adapter1.StopDiscovery` at a dynamic adapter object path.
    pub fn stop_discovery_at(&self, path: &str, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "StopDiscovery", &(), opts)
    }

    /// Call `Adapter1.RemoveDevice` at a dynamic adapter object path.
    pub fn remove_device_at(
        &self,
        path: &str,
        device: &OwnedObjectPath,
        opts: CallOpts,
    ) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "RemoveDevice", &(device,), opts)
    }
}

ouro_ipc::sync_client! {
    /// BlueZ `org.bluez.Device1` client (`NO_AUTO_START`, `CacheProperties::No`).
    pub struct BluezDevice1Client on System,
        dest = "org.bluez",
        path = "/org/bluez/hci0/dev_00_00_00_00_00_00",
        iface = "org.bluez.Device1",
        what = "bluetooth";
    prop trusted = "Trusted": bool [rw, set_trusted];
    fn connect = "Connect"() -> ();
    fn connect_profile = "ConnectProfile"(uuid: &str) -> ();
    fn disconnect = "Disconnect"() -> ();
    fn pair = "Pair"() -> ();
    fn cancel_pairing = "CancelPairing"() -> ();
}

impl BluezDevice1Client {
    fn target_at<'a>(path: &'a str) -> Target<'a> {
        Target {
            path,
            ..Self::TARGET
        }
    }

    /// Write `Device1.Trusted` at a dynamic device object path (no retry, `NO_AUTO_START`).
    pub fn set_trusted_at(&self, path: &str, on: bool, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().set_prop(&target, "Trusted", on, opts)
    }

    /// Call `Device1.Connect` at a dynamic device object path.
    pub fn connect_at(&self, path: &str, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "Connect", &(), opts)
    }

    /// Call `Device1.ConnectProfile` at a dynamic device object path.
    pub fn connect_profile_at(
        &self,
        path: &str,
        uuid: &str,
        opts: CallOpts,
    ) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "ConnectProfile", &(uuid,), opts)
    }

    /// Call `Device1.Disconnect` at a dynamic device object path.
    pub fn disconnect_at(&self, path: &str, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "Disconnect", &(), opts)
    }

    /// Call `Device1.Pair` at a dynamic device object path.
    pub fn pair_at(&self, path: &str, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "Pair", &(), opts)
    }

    /// Call `Device1.CancelPairing` at a dynamic device object path.
    pub fn cancel_pairing_at(&self, path: &str, opts: CallOpts) -> Result<(), IpcError> {
        let target = Self::target_at(path);
        self.bus().call(&target, "CancelPairing", &(), opts)
    }
}

ouro_ipc::sync_client! {
    /// BlueZ `org.bluez.Battery1` client (`NO_AUTO_START`, `CacheProperties::No`).
    pub struct BluezBattery1Client on System,
        dest = "org.bluez",
        path = "/org/bluez/hci0/dev_00_00_00_00_00_00",
        iface = "org.bluez.Battery1",
        what = "bluetooth";
    prop percentage = "Percentage": u8 [ro];
}

impl BluezBattery1Client {
    /// Read `Battery1.Percentage` at a dynamic device object path (`CacheProperties::No`).
    pub fn percentage_at(&self, path: &str) -> Result<u8, IpcError> {
        let target = Target {
            path,
            ..Self::TARGET
        };
        self.bus().get_prop(&target, "Percentage")
    }
}

/// Map an allow-listed BlueZ `org.bluez.Error.Failed` reason token to a typed [`SystemError`].
///
/// Raw BlueZ error messages are never logged or forwarded; only exact allow-listed tokens
/// (`br-connection-page-timeout`, `br-connection-profile-unavailable`) are recognised.
///
/// ```
/// use ouro_system::SystemError;
/// use ouro_system::bluetooth::map_bluez_error_token;
///
/// assert!(matches!(
///     map_bluez_error_token("bluetooth.connect", "br-connection-page-timeout"),
///     Some(SystemError::Timeout { op: "bluetooth.connect" })
/// ));
/// assert!(map_bluez_error_token("bluetooth.connect", "unknown-token").is_none());
/// ```
#[must_use]
pub fn map_bluez_error_token(op: &'static str, token: &str) -> Option<SystemError> {
    match token {
        "br-connection-page-timeout" => Some(SystemError::Timeout { op }),
        "br-connection-profile-unavailable" => Some(SystemError::Unsupported { what: "bluetooth" }),
        _ => None,
    }
}

/// Operation context for BlueZ error mapping so idempotent race errors (`AlreadyConnected`,
/// `NotConnected`, `DoesNotExist`) map to `Ok(())` only for their matching call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BluezOp {
    Connect,
    Disconnect,
    Pair,
    CancelPairing,
    Generic,
}

/// Map an [`IpcError`] from a BlueZ call that never collapses remote errors to `Ok(())`.
pub(crate) fn map_bluez_ipc_error_always(op_label: &'static str, err: IpcError) -> SystemError {
    match map_bluez_ipc_error(BluezOp::Generic, op_label, err) {
        Err(mapped) => mapped,
        Ok(()) => SystemError::Timeout { op: op_label },
    }
}

/// Map an [`IpcError`] from a BlueZ method or property call according to [`BluezOp`].
pub(crate) fn map_bluez_ipc_error(
    op: BluezOp,
    op_label: &'static str,
    err: IpcError,
) -> Result<(), SystemError> {
    if let IpcError::Remote { ref name, .. } = err {
        match name.as_str() {
            "org.bluez.Error.AlreadyConnected" if op == BluezOp::Connect => return Ok(()),
            "org.bluez.Error.NotConnected" if op == BluezOp::Disconnect => return Ok(()),
            "org.bluez.Error.DoesNotExist" if op == BluezOp::CancelPairing => return Ok(()),
            "org.bluez.Error.InProgress" => {
                return Err(SystemError::Busy { what: "bluetooth" });
            }
            "org.bluez.Error.Blocked" => {
                return Err(SystemError::Denied {
                    what: "bluetooth",
                    reason: DeniedReason::Blocked,
                });
            }
            "org.bluez.Error.AuthenticationTimeout" => {
                return Err(SystemError::Timeout { op: op_label });
            }
            "org.bluez.Error.AuthenticationFailed" => {
                return Err(SystemError::Denied {
                    what: "bluetooth",
                    reason: DeniedReason::NeedsInteraction,
                });
            }
            "org.bluez.Error.AuthenticationCanceled"
            | "org.bluez.Error.AuthenticationRejected"
            | "org.bluez.Error.NotAuthorized" => {
                return Err(SystemError::Denied {
                    what: "bluetooth",
                    reason: DeniedReason::AuthCancelled,
                });
            }
            "org.bluez.Error.DoesNotExist" => {
                return Err(SystemError::Gone { what: "bluetooth" });
            }
            _ => {}
        }
    }
    Err(SystemError::from(err))
}
