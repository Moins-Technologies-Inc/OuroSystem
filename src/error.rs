//! Typed, secret-free error enum [`SystemError`] and name-only [`ouro_ipc::IpcError`] mapping
//! (CORE-012, Q2, E227).

use std::fmt;
use std::io;

use ouro_ipc::IpcError;
use ouro_runtime::error::Trace;
use thiserror::Error;

/// Why a system backend or daemon is absent.
///
/// ```
/// use ouro_system::AbsentReason;
///
/// assert_ne!(AbsentReason::NotInstalled, AbsentReason::Masked);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbsentReason {
    /// Binary or D-Bus service file is not installed.
    NotInstalled,
    /// Service is installed (or bus is down) and not currently running.
    NotRunning,
    /// Service unit is masked in systemd.
    Masked,
    /// Required hardware device is not present.
    NoDevice,
    /// Backend is disabled by configuration or feature flags.
    Disabled,
}

/// Why an operation was denied by policy, user cancellation, or hardware/software block.
///
/// ```
/// use ouro_system::DeniedReason;
///
/// assert_ne!(DeniedReason::Permission, DeniedReason::AuthCancelled);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeniedReason {
    /// Bus policy, daemon ACL, or permission query refused access.
    Permission,
    /// Interactive authentication was cancelled or not granted.
    AuthCancelled,
    /// Operation requires interactive authorisation and no agent was available.
    NeedsInteraction,
    /// Radio or device is blocked by a system switch (for example rfkill).
    Blocked,
}

/// Why a confirmation token was rejected (CORE-012 R19, N2, N5).
///
/// ```
/// use ouro_system::ConfirmationReason;
///
/// assert_ne!(ConfirmationReason::Missing, ConfirmationReason::LimitsUntrusted);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfirmationReason {
    /// No confirmation token was supplied for a mutation that requires one.
    Missing,
    /// The supplied token was minted for a different target or plan.
    TargetMismatch,
    /// The supplied token exceeded its configured age limit.
    Stale,
    /// The gesture used to mint the token was weaker than the target requires.
    TooWeak,
    /// System confirmation limits could not be loaded or trusted (fail closed).
    LimitsUntrusted,
}

/// Opaque console command line shown for `Risky` mutations (CORE-012 FD1-confirm rule 3).
///
/// In builds without feature `confirm`, no public constructor exists so every base-trait
/// refusal returns `command: None`.
///
/// ```
/// use ouro_system::SystemError;
///
/// let err = SystemError::SeparatePathRequired { command: None };
/// assert!(err.to_string().contains("console"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct ConsoleCommand(Box<str>);

impl ConsoleCommand {
    /// Borrow the validated console command string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[cfg(feature = "confirm")]
    #[must_use]
    pub(crate) fn from_verified_line(line: Box<str>) -> Self {
        Self(line)
    }
}

impl fmt::Debug for ConsoleCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ConsoleCommand").field(&self.0).finish()
    }
}

impl fmt::Display for ConsoleCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Classification of internal failures carried by [`SystemError::Internal`].
///
/// ```
/// use ouro_system::InternalKind;
///
/// assert_eq!(InternalKind::Reentrant, InternalKind::Reentrant);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternalKind {
    /// Blocking call attempted from an `ouro-runtime` async worker thread (R10).
    Reentrant,
    /// Process runtime or background task stopped unexpectedly.
    Runtime,
    /// Bus or daemon resource quota exceeded (`LimitsExceeded`).
    Limits,
    /// OS-level I/O error kind (without leaking paths or messages).
    Io(io::ErrorKind),
    /// Local D-Bus wire or protocol error.
    Protocol,
    /// Unmapped remote D-Bus error name (name only; never remote error text).
    Remote(Box<str>),
}

/// Typed, secret-free error enum returned by all `ouro-system` operations (Q2, E227).
///
/// Expected outcomes (`Absent`, `Denied`, `Timeout`, `Interrupted`, `Gone`, `Busy`,
/// `Invalid`, `Unsupported`, `ConfirmationRequired`, `SeparatePathRequired`) are declared in
/// `discipline.toml` and carry no [`Trace`]. Failure variants (`Malformed`, `Internal`) carry
/// [`Trace`]. D-Bus error *messages* are never stored, displayed, or logged.
///
/// ```
/// use ouro_system::{AbsentReason, SystemError};
///
/// let err = SystemError::Absent {
///     what: "network",
///     reason: AbsentReason::NotRunning,
/// };
/// assert_eq!(err.to_string(), "network: not available");
/// ```
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SystemError {
    /// Backend, bus, binary, or hardware device is unavailable.
    #[error("{what}: not available")]
    Absent {
        /// Static subsystem or backend label.
        what: &'static str,
        /// Why the backend is absent.
        reason: AbsentReason,
    },
    /// Operation was refused by policy, user cancellation, or radio block.
    #[error("{what}: not permitted")]
    Denied {
        /// Static subsystem or backend label.
        what: &'static str,
        /// Why access was denied.
        reason: DeniedReason,
    },
    /// Operation exceeded its configured deadline.
    #[error("{op}: timed out")]
    Timeout {
        /// Static operation label.
        op: &'static str,
    },
    /// Call was outstanding when the daemon restarted or the bus connection dropped (outcome unknown).
    #[error("{op}: interrupted before completion")]
    Interrupted {
        /// Static operation label.
        op: &'static str,
    },
    /// Target object, device, unit, job, or snapshot no longer exists.
    #[error("{what}: no longer available")]
    Gone {
        /// Static object or subsystem label.
        what: &'static str,
    },
    /// Another operation or client currently holds the resource.
    #[error("{what}: busy")]
    Busy {
        /// Static subsystem or resource label.
        what: &'static str,
    },
    /// Caller supplied an invalid argument or configuration value.
    #[error("{what}: invalid {field}")]
    Invalid {
        /// Static subsystem or operation label.
        what: &'static str,
        /// Name of the invalid field.
        field: &'static str,
    },
    /// Operation is unsupported on this host, device, or build feature set.
    #[error("{what}: unsupported")]
    Unsupported {
        /// Static subsystem or operation label.
        what: &'static str,
    },
    /// Mutation requires a valid confirmation token minted on a local surface (R19).
    #[error("confirm this action in the app")]
    ConfirmationRequired {
        /// Why confirmation is required or was rejected.
        reason: ConfirmationReason,
    },
    /// Risky mutation must be run on a separate text console path (owner decision 1).
    #[error("this change must be run from a text console")]
    SeparatePathRequired {
        /// Optional validated console command line (`None` from base traits or outside token class).
        command: Option<ConsoleCommand>,
    },
    /// Remote daemon or tool returned an unexpected or malformed reply.
    #[error("{op}: unexpected reply")]
    Malformed {
        /// Static operation label.
        op: &'static str,
        /// Creation-site trace.
        trace: Trace,
    },
    /// Internal runtime, reentrancy, quota, I/O, or unmapped remote error.
    #[error("{what}: internal error")]
    Internal {
        /// Structured internal failure kind.
        kind: InternalKind,
        /// Static subsystem label.
        what: &'static str,
        /// Creation-site trace.
        trace: Trace,
    },
}

/// Map a D-Bus error name (never the message text) into a [`SystemError`].
///
/// ```
/// use ouro_system::{SystemError, map_dbus_error_name};
///
/// let err = map_dbus_error_name("bluetooth", "org.bluez.Error.InProgress");
/// assert!(matches!(err, SystemError::Busy { what: "bluetooth" }));
/// ```
#[must_use]
pub fn map_dbus_error_name(what: &'static str, name: &str) -> SystemError {
    match name {
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner" => SystemError::Absent {
            what,
            reason: AbsentReason::NotRunning,
        },
        "org.freedesktop.DBus.Error.NoReply"
        | "org.freedesktop.DBus.Error.Timeout"
        | "org.freedesktop.DBus.Error.TimedOut" => SystemError::Timeout { op: what },
        "org.freedesktop.DBus.Error.Disconnected" => SystemError::Interrupted { op: what },
        "org.freedesktop.DBus.Error.AccessDenied"
        | "org.freedesktop.DBus.Error.AuthFailed"
        | "org.freedesktop.systemd1.OnlyByDependency"
        | "error.no_permissions" => SystemError::Denied {
            what,
            reason: DeniedReason::Permission,
        },
        "org.bluez.Error.Blocked" => SystemError::Denied {
            what,
            reason: DeniedReason::Blocked,
        },
        "org.freedesktop.PolicyKit1.Error.NotAuthorized"
        | "org.bluez.Error.NotAuthorized"
        | "org.bluez.Error.AuthenticationCanceled"
        | "org.bluez.Error.AuthenticationRejected" => SystemError::Denied {
            what,
            reason: DeniedReason::AuthCancelled,
        },
        "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired" => SystemError::Denied {
            what,
            reason: DeniedReason::NeedsInteraction,
        },
        "org.freedesktop.DBus.Error.UnknownObject"
        | "org.freedesktop.DBus.Error.UnknownMethod"
        | "org.freedesktop.DBus.Error.UnknownProperty"
        | "org.freedesktop.systemd1.NoSuchUnit"
        | "org.bluez.Error.DoesNotExist"
        | "error.unknown_config"
        | "error.illegal_snapshot" => SystemError::Gone { what },
        "org.bluez.Error.InProgress" | "error.config_locked" | "error.config_in_use" => {
            SystemError::Busy { what }
        }
        "org.bluez.Error.NotSupported" | "org.freedesktop.DBus.Error.NotSupported" => {
            SystemError::Unsupported { what }
        }
        other => SystemError::Internal {
            kind: InternalKind::Remote(other.into()),
            what,
            trace: Trace::capture(),
        },
    }
}

impl From<IpcError> for SystemError {
    fn from(err: IpcError) -> Self {
        match err {
            IpcError::Unavailable { what, .. } | IpcError::ServiceUnknown { what, .. } => {
                Self::Absent {
                    what,
                    reason: AbsentReason::NotRunning,
                }
            }
            IpcError::ActivationRefused { what, .. } | IpcError::Denied { what, .. } => {
                Self::Denied {
                    what,
                    reason: DeniedReason::Permission,
                }
            }
            IpcError::Timeout { what } => Self::Timeout { op: what },
            IpcError::NeedsInteraction { what } => Self::Denied {
                what,
                reason: DeniedReason::NeedsInteraction,
            },
            IpcError::NotAuthorized { what } => Self::Denied {
                what,
                reason: DeniedReason::AuthCancelled,
            },
            IpcError::VersionMismatch { what, .. } => Self::Unsupported { what },
            IpcError::BadReply { what, trace } => Self::Malformed { op: what, trace },
            IpcError::InvalidTarget { what, field, .. } => Self::Invalid { what, field },
            IpcError::Reentrant { what, trace } => Self::Internal {
                kind: InternalKind::Reentrant,
                what,
                trace,
            },
            IpcError::ForwardedPrivileged { .. } => Self::ConfirmationRequired {
                reason: ConfirmationReason::Missing,
            },
            IpcError::R19Conflict { dest, trace } => Self::Internal {
                kind: InternalKind::Protocol,
                what: dest,
                trace,
            },
            IpcError::Runtime { what, trace } => Self::Internal {
                kind: InternalKind::Runtime,
                what,
                trace,
            },
            IpcError::Limits { what, trace } => Self::Internal {
                kind: InternalKind::Limits,
                what,
                trace,
            },
            IpcError::Io { what, kind, trace } => Self::Internal {
                kind: InternalKind::Io(kind),
                what,
                trace,
            },
            IpcError::Remote { what, name, .. } => map_dbus_error_name(what, &name),
            IpcError::NameExists { .. } => Self::Busy { what: "dbus" },
            IpcError::Protocol { what, trace } => Self::Internal {
                kind: InternalKind::Protocol,
                what,
                trace,
            },
        }
    }
}
