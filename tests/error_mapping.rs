//! `IpcError` -> `SystemError` secret-free name-only mapping tests (CORE-012).

use std::io;

use ouro_ipc::{BusLabel, IpcError, ServiceUnknownReason, map_fdo_error, map_zbus_error};
use ouro_runtime::error::Trace;
use ouro_system::{AbsentReason, ConfirmationReason, DeniedReason, InternalKind, SystemError};

#[test]
fn ipc_error_maps_variants_without_leaking_messages() {
    let canary = "TOP-SECRET-CANARY-TOKEN-9942";

    let fdo_err = zbus::fdo::Error::ServiceUnknown(canary.to_owned());
    let ipc_err = map_fdo_error(&fdo_err, "network", BusLabel::System, None);
    let sys_err = SystemError::from(ipc_err);
    assert!(matches!(
        sys_err,
        SystemError::Absent {
            what: "network",
            reason: AbsentReason::NotRunning,
        }
    ));
    assert!(!sys_err.to_string().contains(canary));
    assert!(!format!("{sys_err:?}").contains(canary));

    let method_err = zbus::Error::MethodError(
        zbus::names::OwnedErrorName::try_from("org.bluez.Error.InProgress")
            .expect("valid error name"),
        Some(canary.to_owned()),
        zbus::Message::method_call("/", "Ping")
            .build(&())
            .expect("msg"),
    );
    let ipc_remote = map_zbus_error(&method_err, "bluetooth", BusLabel::System, None);
    let sys_remote = SystemError::from(ipc_remote);
    assert!(matches!(
        sys_remote,
        SystemError::Busy { what: "bluetooth" }
    ));
    assert!(!sys_remote.to_string().contains(canary));
    assert!(!format!("{sys_remote:?}").contains(canary));
}

#[test]
fn all_ipc_error_kinds_map_to_typed_system_errors() {
    assert!(matches!(
        SystemError::from(IpcError::Unavailable {
            what: "power",
            bus: BusLabel::System,
            trace: Trace::capture(),
        }),
        SystemError::Absent {
            what: "power",
            reason: AbsentReason::NotRunning,
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::ServiceUnknown {
            what: "audio",
            reason: ServiceUnknownReason::Activation,
        }),
        SystemError::Absent {
            what: "audio",
            reason: AbsentReason::NotRunning,
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::Timeout { what: "services" }),
        SystemError::Timeout { op: "services" }
    ));
    assert!(matches!(
        SystemError::from(IpcError::Denied {
            what: "printers",
            trace: Trace::capture(),
        }),
        SystemError::Denied {
            what: "printers",
            reason: DeniedReason::Permission,
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::NeedsInteraction { what: "printers" }),
        SystemError::Denied {
            what: "printers",
            reason: DeniedReason::NeedsInteraction,
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::NotAuthorized { what: "printers" }),
        SystemError::Denied {
            what: "printers",
            reason: DeniedReason::AuthCancelled,
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::VersionMismatch {
            what: "session",
            iface: "org.example.V1".into(),
            trace: Trace::capture(),
        }),
        SystemError::Unsupported { what: "session" }
    ));
    assert!(matches!(
        SystemError::from(IpcError::BadReply {
            what: "media",
            trace: Trace::capture(),
        }),
        SystemError::Malformed { op: "media", .. }
    ));
    assert!(matches!(
        SystemError::from(IpcError::InvalidTarget {
            what: "services",
            field: "name",
            trace: Trace::capture(),
        }),
        SystemError::Invalid {
            what: "services",
            field: "name",
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::Reentrant {
            what: "network",
            trace: Trace::capture(),
        }),
        SystemError::Internal {
            kind: InternalKind::Reentrant,
            what: "network",
            ..
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::ForwardedPrivileged { what: "services" }),
        SystemError::ConfirmationRequired {
            reason: ConfirmationReason::Missing,
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::Io {
            what: "display",
            kind: io::ErrorKind::PermissionDenied,
            trace: Trace::capture(),
        }),
        SystemError::Internal {
            kind: InternalKind::Io(io::ErrorKind::PermissionDenied),
            what: "display",
            ..
        }
    ));
    assert!(matches!(
        SystemError::from(IpcError::Remote {
            what: "snapshots",
            name: "org.freedesktop.DBus.Error.Disconnected".into(),
            trace: Trace::capture(),
        }),
        SystemError::Interrupted { op: "snapshots" }
    ));
    assert!(matches!(
        SystemError::from(IpcError::Remote {
            what: "snapshots",
            name: "org.opensuse.Snapper.UnknownError".into(),
            trace: Trace::capture(),
        }),
        SystemError::Internal {
            kind: InternalKind::Remote(_),
            what: "snapshots",
            ..
        }
    ));
}

#[test]
fn separate_path_and_confirmation_variants_exist_without_confirm_feature() {
    let err = SystemError::SeparatePathRequired { command: None };
    assert!(err.to_string().contains("console"));

    let conf = SystemError::ConfirmationRequired {
        reason: ConfirmationReason::LimitsUntrusted,
    };
    assert!(!conf.to_string().is_empty());
}
