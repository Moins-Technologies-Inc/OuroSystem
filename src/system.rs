//! [`System`] facade and lazy backend accessors (`CORE-012`).

use std::sync::Arc;

use ouro_runtime::Exec;

#[cfg(feature = "audio")]
use crate::audio;
#[cfg(feature = "bluetooth")]
use crate::bluetooth;
#[cfg(feature = "confirm")]
use crate::confirm;
#[cfg(feature = "display")]
use crate::display;
#[cfg(feature = "media")]
use crate::media;
#[cfg(feature = "network")]
use crate::network;
#[cfg(feature = "power")]
use crate::power;
#[cfg(feature = "printers")]
use crate::printers;
#[cfg(feature = "services")]
use crate::services;
#[cfg(feature = "session")]
use crate::session;
#[cfg(feature = "snapshots")]
use crate::snapshots;
#[cfg(not(all(feature = "network", feature = "bluetooth")))]
use crate::{AbsentReason, ServiceOutcome};
use crate::{
    AirplaneReport, Backend, Buses, Capabilities, DomainSet, Hub, Subscription, SystemConfig,
    SystemError, airplane, caps, dbus, lifecycle,
};

/// Entry point to all `ouro-system` backends (`CORE-012`).
///
/// [`System::open`] never blocks, never fails, and performs zero I/O; backends are probed lazily
/// on first use.
pub struct System {
    pub(crate) exec: Exec,
    pub(crate) buses: Buses,
    pub(crate) config: SystemConfig,
    pub(crate) hub: Arc<Hub>,
    pub(crate) caps: Arc<caps::CapabilityTracker>,
    activation: dbus::ActivationPolicy,
    airplane: airplane::AirplaneCoordinator,
    #[cfg(feature = "power")]
    pub(crate) power_slot: Arc<std::sync::OnceLock<Arc<power::PowerBackend>>>,
    #[cfg(feature = "bluetooth")]
    bluetooth_slot: Arc<std::sync::OnceLock<Arc<bluetooth::BluetoothBackend>>>,
    #[cfg(feature = "services")]
    services_slot: Arc<std::sync::OnceLock<Arc<services::ServicesBackend>>>,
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
        #[cfg(feature = "services")]
        let services_slot = Arc::new(std::sync::OnceLock::new());
        #[cfg(any(feature = "power", feature = "bluetooth", feature = "services"))]
        {
            hub.set_lifecycle(Arc::new(lifecycle::SystemLifecycle {
                exec: exec.clone(),
                bus: buses.system.clone(),
                #[cfg(feature = "services")]
                session_bus: buses.session.clone(),
                hub: Arc::clone(&hub),
                caps: Arc::clone(&caps),
                config: cfg.clone(),
                #[cfg(feature = "power")]
                power_slot: Arc::clone(&power_slot),
                #[cfg(feature = "bluetooth")]
                bluetooth_slot: Arc::clone(&bluetooth_slot),
                #[cfg(feature = "services")]
                services_slot: Arc::clone(&services_slot),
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
            #[cfg(feature = "services")]
            services_slot,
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

    /// Services backend handle (`CORE-012g` Slice 1).
    #[cfg(feature = "services")]
    #[must_use]
    pub fn services(&self) -> Option<Arc<dyn services::Services>> {
        if !self.config.backends().iter().any(|b| b == "services") {
            return None;
        }
        let backend = self.services_slot.get_or_init(|| {
            Arc::new(services::ServicesBackend::new(
                self.exec.clone(),
                self.buses.system.clone(),
                self.buses.session.clone(),
                Arc::clone(&self.hub),
                Arc::clone(&self.caps),
                self.config.clone(),
            ))
        });
        Some(Arc::clone(backend) as Arc<dyn services::Services>)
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
