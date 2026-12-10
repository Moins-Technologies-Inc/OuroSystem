//! Lazy per-backend capability probing and live availability tracking (`CORE-012` blocker 9).
//!
//! Capability probes **never** activate a daemon (`StartServiceByName` is never called).
//! The D-Bus probe order is:
//! 1. `org.freedesktop.DBus.NameHasOwner` -> `Available` if owned
//! 2. `org.freedesktop.DBus.ListActivatableNames` -> `Absent(NotRunning)` if absent
//! 3. Bounded no-follow read of `<service_dir>/<name>.service` for `SystemdService=`
//! 4. `org.freedesktop.systemd1.Manager.GetUnitFileState` -> `Absent(Masked)` if masked,
//!    otherwise `Activatable`

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ouro_ipc::{Bus, CallOpts, Event as IpcEvent, Target};
use ouro_runtime::Exec;

use crate::dbus::{DbusRelayGuard, call_no_auto_start, refuse_portal_dest, spawn_dbus_relay};
use crate::error::{AbsentReason, SystemError};
use crate::hub::Hub;
use crate::sysfs::read_string_bounded;
use crate::{Backend, CapState, Capabilities};

/// Default directory containing system D-Bus `.service` activation files.
pub const DEFAULT_SYSTEM_SERVICES_DIR: &str = "/usr/share/dbus-1/system-services";

/// Maximum size in bytes read from a `.service` file when inspecting `SystemdService=`.
const MAX_SERVICE_FILE_BYTES: usize = 8_192;

/// Which bus a backend probe targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusTarget {
    /// System bus.
    System,
    /// User session bus.
    Session,
}

/// Declarative capability probe specification for one backend (`caps!` table entry).
///
/// ```
/// use ouro_system::Backend;
/// use ouro_system::caps::{BackendProbeSpec, BusTarget};
///
/// const SPEC: BackendProbeSpec = BackendProbeSpec {
///     backend: Backend::Network,
///     bus: BusTarget::System,
///     bus_names: &["org.freedesktop.NetworkManager"],
///     required_paths: &[],
///     required_binaries: &[],
/// };
/// assert_eq!(SPEC.backend, Backend::Network);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendProbeSpec {
    /// Backend family being probed.
    pub backend: Backend,
    /// Bus to probe for `bus_names`.
    pub bus: BusTarget,
    /// Well-known D-Bus names associated with this backend.
    pub bus_names: &'static [&'static str],
    /// Optional filesystem/socket paths checked when present.
    pub required_paths: &'static [&'static str],
    /// Optional absolute executable paths checked when present.
    pub required_binaries: &'static [&'static str],
}

/// Declarative `caps!` macro defining a static capability probe table.
///
/// ```
/// use ouro_system::{Backend, caps};
/// use ouro_system::caps::BusTarget;
///
/// caps! {
///     const DEMO_CAPS = [
///         Backend::Network => {
///             bus: BusTarget::System,
///             bus_names: &["org.freedesktop.NetworkManager"],
///             required_paths: &[],
///             required_binaries: &[],
///         },
///     ];
/// }
/// assert_eq!(DEMO_CAPS.len(), 1);
/// ```
#[macro_export]
macro_rules! caps {
    (
        $vis:vis const $name:ident = [
            $(
                $backend:expr => {
                    bus: $bus:expr,
                    bus_names: $bus_names:expr,
                    required_paths: $paths:expr,
                    required_binaries: $bins:expr $(,)?
                }
            ),* $(,)?
        ];
    ) => {
        $vis const $name: &[$crate::caps::BackendProbeSpec] = &[
            $(
                $crate::caps::BackendProbeSpec {
                    backend: $backend,
                    bus: $bus,
                    bus_names: $bus_names,
                    required_paths: $paths,
                    required_binaries: $bins,
                },
            )*
        ];
    };
}

/// Extract the `SystemdService=` unit name from a D-Bus `.service` file body.
///
/// ```
/// use ouro_system::caps::parse_systemd_service_from_file;
///
/// let body = "[D-BUS Service]\nName=org.example.Foo\nSystemdService=foo.service\n";
/// assert_eq!(parse_systemd_service_from_file(body).as_deref(), Some("foo.service"));
/// ```
#[must_use]
pub fn parse_systemd_service_from_file(content: &str) -> Option<String> {
    let mut in_section = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == "[D-BUS Service]";
            continue;
        }
        if in_section && let Some(rest) = line.strip_prefix("SystemdService=") {
            let unit = rest.trim();
            if !unit.is_empty() {
                return Some(unit.to_owned());
            }
        }
    }
    None
}

fn read_systemd_service_unit(bus_name: &str, service_dirs: &[&Path]) -> Option<String> {
    let file_name = format!("{bus_name}.service");
    for dir in service_dirs {
        let path = dir.join(&file_name);
        if let Ok(content) = read_string_bounded(&path, MAX_SERVICE_FILE_BYTES)
            && let Some(unit) = parse_systemd_service_from_file(&content)
        {
            return Some(unit);
        }
    }
    None
}

fn query_activatable_names(bus: &Bus, retries: u8) -> Result<Vec<String>, SystemError> {
    let target = Target {
        dest: "org.freedesktop.DBus",
        path: "/org/freedesktop/DBus",
        iface: "org.freedesktop.DBus",
        what: "caps",
    };
    let attempts = usize::from(retries).saturating_add(1);
    let mut last_err = None;
    for attempt in 0..attempts {
        match call_no_auto_start::<(), Vec<String>>(
            bus,
            &target,
            "ListActivatableNames",
            &(),
            CallOpts::DEFAULT,
        ) {
            Ok(names) => return Ok(names),
            Err(err) => {
                if matches!(err, SystemError::Timeout { .. }) && attempt + 1 < attempts {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last_err.unwrap_or(SystemError::Timeout { op: "caps" }))
}

fn query_unit_file_state(bus: &Bus, unit: &str, retries: u8) -> Result<String, SystemError> {
    let target = Target {
        dest: "org.freedesktop.systemd1",
        path: "/org/freedesktop/systemd1",
        iface: "org.freedesktop.systemd1.Manager",
        what: "caps",
    };
    let attempts = usize::from(retries).saturating_add(1);
    let mut last_err = None;
    for attempt in 0..attempts {
        match call_no_auto_start::<(&str,), String>(
            bus,
            &target,
            "GetUnitFileState",
            &(unit,),
            CallOpts::DEFAULT,
        ) {
            Ok(state) => return Ok(state),
            Err(err) => {
                if matches!(err, SystemError::Timeout { .. }) && attempt + 1 < attempts {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last_err.unwrap_or(SystemError::Timeout { op: "caps" }))
}

/// Probe a single well-known D-Bus service name without ever activating it (`CORE-012` blocker 9).
///
/// Order: `NameHasOwner` -> `ListActivatableNames` -> `SystemdService=` file read ->
/// `GetUnitFileState` (`masked`/`masked-runtime` -> [`CapState::Absent`] with
/// [`AbsentReason::Masked`], otherwise [`CapState::Activatable`]).
pub fn probe_dbus_service(
    bus: &Bus,
    bus_name: &str,
    service_dirs: &[&Path],
    retries: u8,
) -> Result<CapState, SystemError> {
    let _span = ouro_runtime::perf_span!("system.probe", bus_name).entered();
    refuse_portal_dest(bus_name, "caps")?;

    if bus.name_has_owner(bus_name).map_err(SystemError::from)? {
        return Ok(CapState::Available);
    }

    let activatable = query_activatable_names(bus, retries)?;
    if !activatable.iter().any(|n| n == bus_name) {
        return Ok(CapState::Absent(AbsentReason::NotRunning));
    }

    if let Some(unit) = read_systemd_service_unit(bus_name, service_dirs)
        && let Ok(state) = query_unit_file_state(bus, &unit, retries)
        && (state == "masked" || state == "masked-runtime")
    {
        return Ok(CapState::Absent(AbsentReason::Masked));
    }

    Ok(CapState::Activatable)
}

/// Live per-backend capability cache and `NameOwnerChanged` re-probe coordinator.
///
/// ```
/// use std::sync::Arc;
/// use ouro_system::caps::CapabilityTracker;
/// use ouro_system::hub::Hub;
/// use ouro_system::{Backend, CapState};
///
/// let hub = Arc::new(Hub::new(32));
/// let tracker = CapabilityTracker::new(hub);
/// assert_eq!(tracker.snapshot().state(Backend::Power), &CapState::Unknown);
/// ```
pub struct CapabilityTracker {
    caps: Mutex<Capabilities>,
    hub: Arc<Hub>,
}

impl std::fmt::Debug for CapabilityTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapabilityTracker").finish_non_exhaustive()
    }
}

impl CapabilityTracker {
    /// Create a new tracker publishing capability changes to `hub`.
    #[must_use]
    pub fn new(hub: Arc<Hub>) -> Self {
        Self {
            caps: Mutex::new(Capabilities::new()),
            hub,
        }
    }

    /// Return a cloned snapshot of all cached backend capabilities.
    #[must_use]
    pub fn snapshot(&self) -> Capabilities {
        self.caps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Update the cached [`CapState`] for `backend` and publish [`crate::Event::Capability`] if it
    /// changed.
    pub fn set_state(&self, backend: Backend, state: CapState) {
        let changed = {
            let mut guard = self
                .caps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.state(backend) == &state {
                false
            } else {
                guard.set_state(backend, state.clone());
                true
            }
        };
        if changed {
            tracing::info!(
                target: "ouro_system",
                backend = backend.as_str(),
                state = ?state,
                "backend capability changed"
            );
            self.hub.publish_capability(backend, state);
        }
    }

    /// Lazily probe `bus_name` for `backend` only if its current cached state is
    /// [`CapState::Unknown`]. Never activates any daemon.
    pub fn probe_if_unknown(
        &self,
        bus: &Bus,
        backend: Backend,
        bus_name: &str,
        service_dirs: &[&Path],
        retries: u8,
    ) -> Result<CapState, SystemError> {
        let current = self.snapshot().state(backend).clone();
        if current != CapState::Unknown {
            return Ok(current);
        }
        let probed = probe_dbus_service(bus, bus_name, service_dirs, retries)?;
        self.set_state(backend, probed.clone());
        Ok(probed)
    }

    /// Watch `NameOwnerChanged` for `bus_name` and automatically update `backend`'s capability
    /// state on owner appearance or disappearance.
    ///
    /// Dropping the returned [`DbusRelayGuard`] removes the `NameOwnerChanged` match rule.
    pub fn watch_service_owner(
        self: &Arc<Self>,
        exec: &Exec,
        bus: Bus,
        backend: Backend,
        bus_name: &'static str,
        service_dirs: Vec<PathBuf>,
        retries: u8,
    ) -> Result<DbusRelayGuard, SystemError> {
        refuse_portal_dest(bus_name, backend.as_str())?;
        let sub = bus.watch_name(bus_name).map_err(SystemError::from)?;
        let tracker = Arc::clone(self);
        let hub = Arc::clone(&self.hub);
        let exec_c = exec.clone();

        Ok(spawn_dbus_relay(
            exec,
            "caps-name-watch",
            backend,
            backend.domain(),
            sub,
            hub,
            move |ev| {
                if let IpcEvent::NameOwner { owner, .. } = ev {
                    if owner.is_some() {
                        tracker.set_state(backend, CapState::Available);
                        return None;
                    }
                    // Owner vanished: re-probe on blocking pool (never block async worker, R10).
                    let bus_c = bus.clone();
                    let tracker_c = Arc::clone(&tracker);
                    let dirs_c = service_dirs.clone();
                    drop(exec_c.blocking("caps-reprobe", move || {
                        let dir_refs: Vec<&Path> = dirs_c.iter().map(PathBuf::as_path).collect();
                        let next = probe_dbus_service(&bus_c, bus_name, &dir_refs, retries)
                            .unwrap_or(CapState::Absent(AbsentReason::NotRunning));
                        tracker_c.set_state(backend, next);
                    }));
                }
                None
            },
        ))
    }
}
