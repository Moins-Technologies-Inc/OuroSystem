//! Shared synchronous, event-driven system backends and base traits for OuroCore
//! (`ouro-system`, CORE-012).
//!
//! `ouro-system` never holds secrets, never elevates itself, never creates a second async
//! runtime, never activates daemons as a side effect, and links zero `ouro-privileged-client`
//! types unless opt-in confirmation/privileged features are enabled (FD1-confirm).

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use std::collections::BTreeMap;
use std::ops::BitOr;
use std::sync::Arc;

use ouro_ipc::Bus;
use ouro_runtime::Exec;

pub mod airplane;
pub mod bluetooth_config;
pub mod caps;
pub mod config;
#[cfg(feature = "confirm")]
pub mod confirm;
mod confirm_docs;
pub mod dbus;
pub mod denylist;
pub mod error;
pub mod exec;
pub mod fdwatch;
pub mod hub;
mod lifecycle;
pub mod power_config;
pub mod sysfs;
pub mod text;
pub mod traits;
pub mod varlink;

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
    AcFallbackConfig, ActivationConfig, BackoffRange, BluetoothConfig, BluetoothDiscoveryConfig,
    BluetoothTransportConfig, ChildrenConfig, EventsConfig, ExecConfig, IdentifierLogMode,
    LimitsConfig, PlanSetterKind, PowerConfig, RetryConfig, SystemConfig, SystemLogConfig,
    VarlinkConfig, default_compiled_backends, validate_identifier_log_mode,
};
#[cfg(feature = "confirm")]
pub use confirm::{ActionTarget, ConfirmedAction, map_mint_error};
pub use error::{
    AbsentReason, ConfirmationReason, ConsoleCommand, DeniedReason, InternalKind, SystemError,
    map_dbus_error_name,
};
pub use hub::{EventKey, Hub, Subscription};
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
    #[cfg(all(feature = "network", feature = "confirm"))]   __gate_network_confirm   : network::NetworkConfirm     => "confirm",
    #[cfg(all(feature = "power", feature = "confirm"))]     __gate_power_confirm     : power::PowerConfirm         => "confirm",
    #[cfg(all(feature = "services", feature = "confirm"))]  __gate_services_confirm  : services::ServicesConfirm   => "confirm",
    #[cfg(all(feature = "printers", feature = "confirm"))]  __gate_printers_confirm  : printers::PrintersConfirm   => "confirm",
    #[cfg(all(feature = "snapshots", feature = "confirm"))] __gate_snapshots_confirm : snapshots::SnapshotsConfirm => "confirm",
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

    /// Primary [`DomainSet`] bits associated with this backend.
    #[must_use]
    pub const fn domain(self) -> DomainSet {
        match self {
            Self::Network => DomainSet::NETWORK.union(DomainSet::NETWORK_APS),
            Self::Bluetooth => DomainSet::BLUETOOTH,
            Self::Audio => DomainSet::AUDIO,
            Self::Media => DomainSet::MEDIA,
            Self::Power => DomainSet::POWER.union(DomainSet::POWER_PLAN),
            Self::Session => DomainSet::SESSION,
            Self::Services => DomainSet::SERVICES,
            Self::Display => DomainSet::DISPLAY.union(DomainSet::DISPLAY_MONITORS),
            Self::Printers => DomainSet::PRINTERS.union(DomainSet::PRINTER_JOBS),
            Self::Snapshots => DomainSet::SNAPSHOTS,
        }
    }

    /// Primary activatable D-Bus well-known name for explicit [`System::activate`], if any.
    #[must_use]
    pub const fn activatable_bus_name(self) -> Option<&'static str> {
        match self {
            Self::Snapshots => Some("org.opensuse.Snapper"),
            Self::Printers => Some("org.opensuse.CupsPkHelper.Mechanism"),
            _ => None,
        }
    }
}

/// Bitset selecting event domains for [`System::subscribe`].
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

    /// Construct a [`DomainSet`] from raw bitmask bits (masked to defined domains).
    #[must_use]
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// Return the underlying raw bitmask.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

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

    /// Return `true` if `self` and `other` share at least one domain bit.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Return `true` if no domain bits are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Return all distinct [`Backend`]s covered by this domain set in canonical order.
    #[must_use]
    pub fn backends(self) -> Vec<Backend> {
        Backend::ALL
            .iter()
            .copied()
            .filter(|b| self.intersects(b.domain()))
            .collect()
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

/// Unified change event delivered through [`Subscription`].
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
    hub: Arc<Hub>,
    caps: Arc<caps::CapabilityTracker>,
    activation: dbus::ActivationPolicy,
    airplane: airplane::AirplaneCoordinator,
    #[cfg(feature = "power")]
    power_slot: Arc<std::sync::OnceLock<Arc<power::PowerBackend>>>,
    #[cfg(feature = "bluetooth")]
    bluetooth_slot: Arc<std::sync::OnceLock<Arc<bluetooth::BluetoothBackend>>>,
    #[cfg(feature = "confirm")]
    pub(crate) confirm_limits: confirm::system::ConfirmLimitsState,
}

impl std::fmt::Debug for System {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("System")
            .field("capabilities", &self.caps.snapshot())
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
        let hub = Arc::new(Hub::new(usize::from(*cfg.events().queue_capacity())));
        let caps = Arc::new(caps::CapabilityTracker::new(Arc::clone(&hub)));
        let activation = dbus::ActivationPolicy::new(cfg.activation());
        #[cfg(feature = "power")]
        let power_slot = Arc::new(std::sync::OnceLock::new());
        #[cfg(feature = "bluetooth")]
        let bluetooth_slot = Arc::new(std::sync::OnceLock::new());
        #[cfg(any(feature = "power", feature = "bluetooth"))]
        {
            hub.set_lifecycle(Arc::new(lifecycle::SystemLifecycle {
                exec: exec.clone(),
                bus: buses.system.clone(),
                hub: Arc::clone(&hub),
                caps: Arc::clone(&caps),
                config: cfg.clone(),
                #[cfg(feature = "power")]
                power_slot: Arc::clone(&power_slot),
                #[cfg(feature = "bluetooth")]
                bluetooth_slot: Arc::clone(&bluetooth_slot),
            }));
        }
        Self {
            exec: exec.clone(),
            buses,
            config: cfg.clone(),
            hub,
            caps,
            activation,
            airplane: airplane::AirplaneCoordinator::new(),
            #[cfg(feature = "power")]
            power_slot,
            #[cfg(feature = "bluetooth")]
            bluetooth_slot,
            #[cfg(feature = "confirm")]
            confirm_limits: confirm::system::ConfirmLimitsState::untrusted(),
        }
    }

    /// Return the current cached capability view (never activates any daemon).
    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        self.caps.snapshot()
    }

    /// Borrow the shared [`Hub`] for event publishing and inspection.
    #[must_use]
    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// Subscribe to change events for `domains`.
    ///
    /// Dropping the returned [`Subscription`] unsubscribes and tears down per-domain sources
    /// when the last subscriber for a domain drops.
    #[must_use]
    pub fn subscribe(&self, domains: DomainSet) -> Subscription {
        self.hub.subscribe(domains)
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

    /// Network backend handle (`None` until `OuroSystem#2` lands).
    #[cfg(feature = "network")]
    #[must_use]
    pub fn network(&self) -> Option<Arc<dyn network::Network>> {
        None
    }

    /// Mullvad backend handle (`None` until `OuroSystem#2` lands).
    #[cfg(feature = "mullvad")]
    #[must_use]
    pub fn mullvad(&self) -> Option<Arc<dyn network::Mullvad>> {
        None
    }

    #[cfg(feature = "bluetooth")]
    fn bluetooth_backend(&self) -> Option<Arc<bluetooth::BluetoothBackend>> {
        if !self.config.backends().iter().any(|b| b == "bluetooth") {
            return None;
        }
        let backend = self.bluetooth_slot.get_or_init(|| {
            Arc::new(bluetooth::BluetoothBackend::new(
                self.exec.clone(),
                self.buses.system.clone(),
                Arc::clone(&self.hub),
                Arc::clone(&self.caps),
                self.config.clone(),
            ))
        });
        Some(Arc::clone(backend))
    }

    /// Bluetooth backend handle (`CORE-012b` Slice 1).
    #[cfg(feature = "bluetooth")]
    #[must_use]
    pub fn bluetooth(&self) -> Option<Arc<dyn bluetooth::Bluetooth>> {
        self.bluetooth_backend()
            .map(|b| b as Arc<dyn bluetooth::Bluetooth>)
    }

    /// Audio backend handle (`None` until `OuroSystem#4` lands).
    #[cfg(feature = "audio")]
    #[must_use]
    pub fn audio(&self) -> Option<Arc<dyn audio::Audio>> {
        None
    }

    /// Media backend handle (`None` until `OuroSystem#5` lands).
    #[cfg(feature = "media")]
    #[must_use]
    pub fn media(&self) -> Option<Arc<dyn media::Media>> {
        None
    }

    #[cfg(feature = "power")]
    pub(crate) fn power_backend(&self) -> Option<Arc<power::PowerBackend>> {
        if !self.config.backends().iter().any(|b| b == "power") {
            return None;
        }
        let backend = self.power_slot.get_or_init(|| {
            let be = power::PowerBackend::new(
                self.exec.clone(),
                self.buses.system.clone(),
                Arc::clone(&self.hub),
                Arc::clone(&self.caps),
                self.config.clone(),
            );
            #[cfg(feature = "confirm")]
            let be = be.with_confirm_limits(self.confirm_limits);
            Arc::new(be)
        });
        Some(Arc::clone(backend))
    }

    /// Power backend handle (`CORE-012e` Slice 1).
    #[cfg(feature = "power")]
    #[must_use]
    pub fn power(&self) -> Option<Arc<dyn power::Power>> {
        self.power_backend().map(|b| b as Arc<dyn power::Power>)
    }

    /// Narrow power-plan source handle for `CORE-002` (`CORE-012e` Slice 1).
    #[cfg(feature = "power")]
    #[must_use]
    pub fn plan_source(&self) -> Option<Arc<dyn power::PlanSource>> {
        self.power_backend()
            .map(|b| b as Arc<dyn power::PlanSource>)
    }

    /// Session backend handle (`None` until `OuroSystem#7` lands).
    #[cfg(feature = "session")]
    #[must_use]
    pub fn session(&self) -> Option<Arc<dyn session::Session>> {
        None
    }

    /// Services backend handle (`None` until `OuroSystem#8` lands).
    #[cfg(feature = "services")]
    #[must_use]
    pub fn services(&self) -> Option<Arc<dyn services::Services>> {
        None
    }

    /// Display backend handle (`None` until `OuroSystem#9` lands).
    #[cfg(feature = "display")]
    #[must_use]
    pub fn display(&self) -> Option<Arc<dyn display::Display>> {
        None
    }

    /// Printers backend handle (`None` until `OuroSystem#10` lands).
    #[cfg(feature = "printers")]
    #[must_use]
    pub fn printers(&self) -> Option<Arc<dyn printers::Printers>> {
        None
    }

    /// Snapshots backend handle (`None` until `OuroSystem#11` lands).
    #[cfg(feature = "snapshots")]
    #[must_use]
    pub fn snapshots(&self) -> Option<Arc<dyn snapshots::Snapshots>> {
        None
    }

    /// Explicitly activate an activatable daemon for `backend` via `Bus::start_service`
    /// (`system.activation.allowed` allow-list enforced; never retried).
    pub fn activate(&self, backend: Backend) -> Result<(), SystemError> {
        let Some(bus_name) = backend.activatable_bus_name() else {
            return Err(SystemError::Unsupported {
                what: backend.as_str(),
            });
        };
        self.activation
            .activate_service(&self.buses.system, bus_name, backend.as_str())
    }

    /// Toggle airplane mode across NetworkManager and BlueZ (owner decision 6; via D-Bus only,
    /// never `the kernel rfkill device`).
    #[must_use]
    pub fn set_airplane_mode(&self, _on: bool) -> AirplaneReport {
        #[cfg(all(feature = "network", feature = "bluetooth"))]
        {
            let net = self.network();
            let bt = self.bluetooth();
            self.airplane
                .set_airplane_mode(_on, net.as_deref(), bt.as_deref())
        }
        #[cfg(not(all(feature = "network", feature = "bluetooth")))]
        {
            let _unused = &self.airplane;
            AirplaneReport {
                network: ServiceOutcome::Skipped(AbsentReason::Disabled),
                bluetooth: ServiceOutcome::Skipped(AbsentReason::Disabled),
            }
        }
    }
}
