//! Shared synchronous, event-driven system backends and base traits for OuroCore
//! (`ouro-system`, CORE-012 Slice 1).
//!
//! `ouro-system` never holds secrets, never elevates itself, never creates a second async
//! runtime, never activates daemons as a side effect, and links zero `ouro-privileged-client`
//! types unless opt-in confirmation/privileged features are enabled (FD1-confirm).

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use std::collections::BTreeMap;
use std::ops::BitOr;

use ouro_ipc::Bus;
use ouro_runtime::Exec;

pub mod config;
pub mod error;
pub mod traits;

#[cfg(feature = "audio")]
pub mod audio;
#[cfg(feature = "bluetooth")]
pub mod bluetooth;
#[cfg(feature = "display")]
pub mod display;
#[cfg(feature = "media")]
pub mod media;
#[cfg(feature = "network")]
pub mod network;
#[cfg(feature = "power")]
pub mod power;
#[cfg(feature = "printers")]
pub mod printers;
#[cfg(feature = "services")]
pub mod services;
#[cfg(feature = "session")]
pub mod session;
#[cfg(feature = "snapshots")]
pub mod snapshots;

pub use config::{
    ActivationConfig, BackoffRange, ChildrenConfig, EventsConfig, ExecConfig, IdentifierLogMode,
    LimitsConfig, RetryConfig, SystemConfig, SystemLogConfig, VarlinkConfig,
    default_compiled_backends, validate_identifier_log_mode,
};
pub use error::{
    AbsentReason, ConfirmationReason, ConsoleCommand, DeniedReason, InternalKind, SystemError,
    map_dbus_error_name,
};
pub use traits::TraitInfo;

traits! {
    #[cfg(feature = "network")]   __gate_network   : network::Network     => "network",
    #[cfg(feature = "mullvad")]   __gate_mullvad   : network::Mullvad     => "mullvad",
    #[cfg(feature = "bluetooth")] __gate_bluetooth : bluetooth::Bluetooth => "bluetooth",
    #[cfg(feature = "audio")]     __gate_audio     : audio::Audio         => "audio",
    #[cfg(feature = "media")]     __gate_media     : media::Media         => "media",
    #[cfg(feature = "power")]     __gate_power     : power::PlanSource    => "power",
    #[cfg(feature = "power")]     __gate_power     : power::Power         => "power",
    #[cfg(feature = "session")]   __gate_session   : session::Session     => "session",
    #[cfg(feature = "services")]  __gate_services  : services::Services   => "services",
    #[cfg(feature = "display")]   __gate_display   : display::Display     => "display",
    #[cfg(feature = "printers")]  __gate_printers  : printers::Printers   => "printers",
    #[cfg(feature = "snapshots")] __gate_snapshots : snapshots::Snapshots => "snapshots",
}

/// The application's shared system and session D-Bus handles (`CORE-007`, R1).
///
/// `ouro-system` never opens a D-Bus connection itself.
#[derive(Clone)]
pub struct Buses {
    /// System bus handle.
    pub system: Bus,
    /// User session bus handle.
    pub session: Bus,
}

impl std::fmt::Debug for Buses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buses").finish_non_exhaustive()
    }
}

/// Enumeration of the 10 `ouro-system` backend families.
///
/// ```
/// use ouro_system::Backend;
///
/// assert_eq!(Backend::ALL.len(), 10);
/// assert_eq!(Backend::Network.as_str(), "network");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Backend {
    /// NetworkManager and optional Mullvad (`CORE-012a`).
    Network,
    /// BlueZ Bluetooth (`CORE-012b`).
    Bluetooth,
    /// PipeWire / WirePlumber audio (`CORE-012c`).
    Audio,
    /// MPRIS media players (`CORE-012d`).
    Media,
    /// UPower, power plans, and logind power actions (`CORE-012e`).
    Power,
    /// logind sessions, userdb, and display manager (`CORE-012f`).
    Session,
    /// systemd system and user units (`CORE-012g`).
    Services,
    /// Backlight, Hyprland monitors, and night light (`CORE-012h`).
    Display,
    /// CUPS IPP printers and Avahi discovery (`CORE-012i`).
    Printers,
    /// Snapper snapshots (`CORE-012j`).
    Snapshots,
}

impl Backend {
    /// All 10 backend families in canonical plan order (`CORE-012a`..`j`).
    pub const ALL: &'static [Self] = &[
        Self::Network,
        Self::Bluetooth,
        Self::Audio,
        Self::Media,
        Self::Power,
        Self::Session,
        Self::Services,
        Self::Display,
        Self::Printers,
        Self::Snapshots,
    ];

    /// Canonical lowercase name matching Cargo features and `system.backends`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Bluetooth => "bluetooth",
            Self::Audio => "audio",
            Self::Media => "media",
            Self::Power => "power",
            Self::Session => "session",
            Self::Services => "services",
            Self::Display => "display",
            Self::Printers => "printers",
            Self::Snapshots => "snapshots",
        }
    }
}

/// Bitset selecting event domains for `System::subscribe`.
///
/// ```
/// use ouro_system::DomainSet;
///
/// let set = DomainSet::NETWORK | DomainSet::POWER_PLAN;
/// assert!(set.contains(DomainSet::NETWORK));
/// assert!(set.contains(DomainSet::POWER_PLAN));
/// assert!(!set.contains(DomainSet::AUDIO));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct DomainSet(u16);

impl DomainSet {
    /// Empty domain set.
    pub const EMPTY: Self = Self(0);
    /// Core network state, devices, profiles, and active connections (8 match rules).
    pub const NETWORK: Self = Self(1 << 0);
    /// Visible Wi-Fi access points (adds 4 AP match rules only while subscribed).
    pub const NETWORK_APS: Self = Self(1 << 1);
    /// Bluetooth adapters, devices, and pairing events.
    pub const BLUETOOTH: Self = Self(1 << 2);
    /// PipeWire audio graph (`pw-dump -N -m` runs only while subscribed).
    pub const AUDIO: Self = Self(1 << 3);
    /// MPRIS media players.
    pub const MEDIA: Self = Self(1 << 4);
    /// Full power state (battery, AC, lid, sleep/shutdown, plan).
    pub const POWER: Self = Self(1 << 5);
    /// Narrow power-plan source events for `CORE-002`.
    pub const POWER_PLAN: Self = Self(1 << 6);
    /// Sessions, users, lock, and idle state.
    pub const SESSION: Self = Self(1 << 7);
    /// systemd unit and job state.
    pub const SERVICES: Self = Self(1 << 8);
    /// Display brightness and night light.
    pub const DISPLAY: Self = Self(1 << 9);
    /// Compositor monitor topology (`.socket2.sock` connected only while subscribed).
    pub const DISPLAY_MONITORS: Self = Self(1 << 10);
    /// Printer queues and state (`ippget` active only while subscribed).
    pub const PRINTERS: Self = Self(1 << 11);
    /// Printer jobs (`Create-Job-Subscriptions` active only while subscribed).
    pub const PRINTER_JOBS: Self = Self(1 << 12);
    /// Snapper snapshot signals.
    pub const SNAPSHOTS: Self = Self(1 << 13);
    /// All defined event domains.
    pub const ALL: Self = Self((1 << 14) - 1);

    /// Combine two domain sets.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Return `true` if every bit in `other` is present in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Return `true` if no domain bits are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for DomainSet {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Bounded explanation attached to [`CapState::Degraded`].
///
/// ```
/// use ouro_system::DegradeReason;
///
/// let reason = DegradeReason::new("fallback active");
/// assert_eq!(reason.as_str(), "fallback active");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DegradeReason(Box<str>);

impl DegradeReason {
    /// Construct a degrade reason.
    #[must_use]
    pub fn new(reason: impl Into<Box<str>>) -> Self {
        Self(reason.into())
    }

    /// Borrow the reason string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Probed capability state for one backend (`CORE-012` capability detection).
///
/// ```
/// use ouro_system::{AbsentReason, CapState};
///
/// assert_ne!(CapState::Unknown, CapState::Absent(AbsentReason::Masked));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapState {
    /// Not yet probed (initial state returned by `System::open`).
    Unknown,
    /// Backend is available and ready.
    Available,
    /// Backend is D-Bus activatable and not masked; requires explicit `System::activate`.
    Activatable,
    /// Backend is running in a reduced fallback mode.
    Degraded(DegradeReason),
    /// Backend is present but access was denied by policy.
    Denied,
    /// Backend is unavailable for a specific [`AbsentReason`].
    Absent(AbsentReason),
}

/// Effective permission answer reported by NM `GetPermissions`, `logind` `Can*`, Snapper, or polkit.
///
/// ```
/// use ouro_system::Permission;
///
/// assert_ne!(Permission::Yes, Permission::Auth);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    /// Permitted without interactive prompt.
    Yes,
    /// Permitted after interactive authorisation (polkit prompt).
    Auth,
    /// Not permitted.
    No,
}

/// Cached per-backend capability and permission snapshot.
///
/// ```
/// use ouro_system::{Backend, CapState, Capabilities};
///
/// let caps = Capabilities::new();
/// assert_eq!(caps.state(Backend::Power), &CapState::Unknown);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    states: BTreeMap<Backend, CapState>,
    permissions: BTreeMap<(Backend, Box<str>), Permission>,
}

impl Capabilities {
    /// Construct an unprobed capability map with every backend set to [`CapState::Unknown`].
    #[must_use]
    pub fn new() -> Self {
        let mut states = BTreeMap::new();
        for &backend in Backend::ALL {
            states.insert(backend, CapState::Unknown);
        }
        Self {
            states,
            permissions: BTreeMap::new(),
        }
    }

    /// Return the cached [`CapState`] for `backend`.
    #[must_use]
    pub fn state(&self, backend: Backend) -> &CapState {
        self.states.get(&backend).unwrap_or(&CapState::Unknown)
    }

    /// Record an updated [`CapState`] for `backend`.
    pub fn set_state(&mut self, backend: Backend, state: CapState) {
        self.states.insert(backend, state);
    }

    /// Look up a cached per-action [`Permission`].
    #[must_use]
    pub fn permission(&self, backend: Backend, action: &str) -> Option<Permission> {
        self.permissions
            .get(&(backend, Box::<str>::from(action)))
            .copied()
    }

    /// Record a cached per-action [`Permission`].
    pub fn set_permission(
        &mut self,
        backend: Backend,
        action: impl Into<Box<str>>,
        perm: Permission,
    ) {
        self.permissions.insert((backend, action.into()), perm);
    }
}

impl Default for Capabilities {
    fn default() -> Self {
        Self::new()
    }
}

/// Unified change event delivered through `Subscription`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// A backend's capability state changed.
    Capability {
        /// Affected backend.
        backend: Backend,
        /// New capability state.
        state: CapState,
    },
    /// Network backend event.
    #[cfg(feature = "network")]
    Network(network::NetworkEvent),
    /// Bluetooth backend event.
    #[cfg(feature = "bluetooth")]
    Bluetooth(bluetooth::BluetoothEvent),
    /// Audio backend event.
    #[cfg(feature = "audio")]
    Audio(audio::AudioEvent),
    /// Media backend event.
    #[cfg(feature = "media")]
    Media(media::MediaEvent),
    /// Power backend event.
    #[cfg(feature = "power")]
    Power(power::PowerEvent),
    /// Session backend event.
    #[cfg(feature = "session")]
    Session(session::SessionEvent),
    /// Services backend event.
    #[cfg(feature = "services")]
    Services(services::ServicesEvent),
    /// Display backend event.
    #[cfg(feature = "display")]
    Display(display::DisplayEvent),
    /// Printers backend event.
    #[cfg(feature = "printers")]
    Printers(printers::PrintersEvent),
    /// Snapshots backend event.
    #[cfg(feature = "snapshots")]
    Snapshots(snapshots::SnapshotsEvent),
    /// Queue overflowed or stream/daemon restarted: consumer must re-read this backend with `snapshot()`.
    Resync(Backend),
}

/// Per-service outcome in [`AirplaneReport`].
#[derive(Debug)]
pub enum ServiceOutcome {
    /// Service switch succeeded.
    Done,
    /// Service was compiled out, disabled, or daemon absent.
    Skipped(AbsentReason),
    /// Service switch failed with a typed error.
    Failed(SystemError),
}

/// Per-service report returned by [`System::set_airplane_mode`] (owner decision 6; via D-Bus only).
#[derive(Debug)]
pub struct AirplaneReport {
    /// NetworkManager Wi-Fi + WWAN switch outcome.
    pub network: ServiceOutcome,
    /// BlueZ adapter power switch outcome.
    pub bluetooth: ServiceOutcome,
}

/// Entry point to all `ouro-system` backends (`CORE-012`).
///
/// [`System::open`] never blocks, never fails, and performs zero I/O; backends are probed lazily
/// on first use.
pub struct System {
    exec: Exec,
    buses: Buses,
    config: SystemConfig,
    capabilities: Capabilities,
}

impl std::fmt::Debug for System {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("System")
            .field("capabilities", &self.capabilities)
            .finish_non_exhaustive()
    }
}

impl System {
    /// Construct a `System` handle with zero I/O (`< 1 ms`).
    ///
    /// Takes no confirmation limits argument so builds without feature `confirm` name no
    /// `ouro-privileged-client` types (FD1-confirm).
    ///
    /// ```no_run
    /// use ouro_ipc::{Bus, BusKind, IpcConfig};
    /// use ouro_system::{Buses, System, SystemConfig};
    ///
    /// let exec = ouro_runtime::exec().expect("runtime initialized");
    /// let ipc = IpcConfig::default();
    /// let buses = Buses {
    ///     system: Bus::lazy(&exec, BusKind::System, &ipc),
    ///     session: Bus::lazy(&exec, BusKind::Session, &ipc),
    /// };
    /// let sys = System::open(&exec, buses, &SystemConfig::default());
    /// let _caps = sys.capabilities();
    /// ```
    #[must_use]
    pub fn open(exec: &Exec, buses: Buses, cfg: &SystemConfig) -> Self {
        Self {
            exec: exec.clone(),
            buses,
            config: cfg.clone(),
            capabilities: Capabilities::new(),
        }
    }

    /// Return the current cached capability view (never activates any daemon).
    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    /// Borrow the `SystemConfig` snapshot captured at [`System::open`].
    #[must_use]
    pub fn config(&self) -> &SystemConfig {
        &self.config
    }

    /// Borrow the shared system and session D-Bus handles.
    #[must_use]
    pub fn buses(&self) -> &Buses {
        &self.buses
    }

    /// Borrow the process-wide `ouro-runtime` executor handle.
    #[must_use]
    pub fn exec(&self) -> &Exec {
        &self.exec
    }

    /// Network backend handle (`None` in Slice 1 until `OuroSystem#2` lands).
    #[cfg(feature = "network")]
    #[must_use]
    pub fn network(&self) -> Option<std::sync::Arc<dyn network::Network>> {
        None
    }

    /// Mullvad backend handle (`None` in Slice 1 until `OuroSystem#2` lands).
    #[cfg(feature = "mullvad")]
    #[must_use]
    pub fn mullvad(&self) -> Option<std::sync::Arc<dyn network::Mullvad>> {
        None
    }

    /// Bluetooth backend handle (`None` in Slice 1 until `OuroSystem#3` lands).
    #[cfg(feature = "bluetooth")]
    #[must_use]
    pub fn bluetooth(&self) -> Option<std::sync::Arc<dyn bluetooth::Bluetooth>> {
        None
    }

    /// Audio backend handle (`None` in Slice 1 until `OuroSystem#4` lands).
    #[cfg(feature = "audio")]
    #[must_use]
    pub fn audio(&self) -> Option<std::sync::Arc<dyn audio::Audio>> {
        None
    }

    /// Media backend handle (`None` in Slice 1 until `OuroSystem#5` lands).
    #[cfg(feature = "media")]
    #[must_use]
    pub fn media(&self) -> Option<std::sync::Arc<dyn media::Media>> {
        None
    }

    /// Power backend handle (`None` in Slice 1 until `OuroSystem#6` lands).
    #[cfg(feature = "power")]
    #[must_use]
    pub fn power(&self) -> Option<std::sync::Arc<dyn power::Power>> {
        None
    }

    /// Narrow power-plan source handle for `CORE-002` (`None` in Slice 1 until `OuroSystem#6` lands).
    #[cfg(feature = "power")]
    #[must_use]
    pub fn plan_source(&self) -> Option<std::sync::Arc<dyn power::PlanSource>> {
        None
    }

    /// Session backend handle (`None` in Slice 1 until `OuroSystem#7` lands).
    #[cfg(feature = "session")]
    #[must_use]
    pub fn session(&self) -> Option<std::sync::Arc<dyn session::Session>> {
        None
    }

    /// Services backend handle (`None` in Slice 1 until `OuroSystem#8` lands).
    #[cfg(feature = "services")]
    #[must_use]
    pub fn services(&self) -> Option<std::sync::Arc<dyn services::Services>> {
        None
    }

    /// Display backend handle (`None` in Slice 1 until `OuroSystem#9` lands).
    #[cfg(feature = "display")]
    #[must_use]
    pub fn display(&self) -> Option<std::sync::Arc<dyn display::Display>> {
        None
    }

    /// Printers backend handle (`None` in Slice 1 until `OuroSystem#10` lands).
    #[cfg(feature = "printers")]
    #[must_use]
    pub fn printers(&self) -> Option<std::sync::Arc<dyn printers::Printers>> {
        None
    }

    /// Snapshots backend handle (`None` in Slice 1 until `OuroSystem#11` lands).
    #[cfg(feature = "snapshots")]
    #[must_use]
    pub fn snapshots(&self) -> Option<std::sync::Arc<dyn snapshots::Snapshots>> {
        None
    }

    /// Explicitly activate an activatable daemon for `backend` (wired in `OuroSystem#13`).
    pub fn activate(&self, backend: Backend) -> Result<(), SystemError> {
        Err(SystemError::Unsupported {
            what: backend.as_str(),
        })
    }

    /// Toggle airplane mode across NetworkManager and BlueZ (wired in `OuroSystem#13`; via D-Bus only).
    #[must_use]
    pub fn set_airplane_mode(&self, _on: bool) -> AirplaneReport {
        AirplaneReport {
            network: ServiceOutcome::Skipped(AbsentReason::Disabled),
            bluetooth: ServiceOutcome::Skipped(AbsentReason::Disabled),
        }
    }
}
