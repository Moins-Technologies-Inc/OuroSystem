//! Unified [`crate::hub::DomainLifecycle`] coordinator for lazy backend domain watchers.

#[cfg(any(feature = "power", feature = "bluetooth"))]
use std::sync::{Arc, OnceLock};

#[cfg(any(feature = "power", feature = "bluetooth"))]
use ouro_ipc::Bus;
#[cfg(any(feature = "power", feature = "bluetooth"))]
use ouro_runtime::Exec;

#[cfg(any(feature = "power", feature = "bluetooth"))]
use crate::DomainSet;
#[cfg(any(feature = "power", feature = "bluetooth"))]
use crate::caps::CapabilityTracker;
#[cfg(any(feature = "power", feature = "bluetooth"))]
use crate::config::SystemConfig;
#[cfg(any(feature = "power", feature = "bluetooth"))]
use crate::hub::{DomainLifecycle, Hub};

#[cfg(any(feature = "power", feature = "bluetooth"))]
pub(crate) struct SystemLifecycle {
    pub(crate) exec: Exec,
    pub(crate) bus: Bus,
    pub(crate) hub: Arc<Hub>,
    pub(crate) caps: Arc<CapabilityTracker>,
    pub(crate) config: SystemConfig,
    #[cfg(feature = "power")]
    pub(crate) power_slot: Arc<OnceLock<Arc<crate::power::PowerBackend>>>,
    #[cfg(feature = "bluetooth")]
    pub(crate) bluetooth_slot: Arc<OnceLock<Arc<crate::bluetooth::BluetoothBackend>>>,
}

#[cfg(any(feature = "power", feature = "bluetooth"))]
impl DomainLifecycle for SystemLifecycle {
    fn on_domains_activated(&self, newly_active: DomainSet) {
        #[cfg(feature = "power")]
        if newly_active.intersects(DomainSet::POWER | DomainSet::POWER_PLAN)
            && self.config.backends().iter().any(|b| b == "power")
        {
            let backend = self.power_slot.get_or_init(|| {
                Arc::new(crate::power::PowerBackend::new(
                    self.exec.clone(),
                    self.bus.clone(),
                    Arc::clone(&self.hub),
                    Arc::clone(&self.caps),
                    self.config.clone(),
                ))
            });
            backend.activate_domains(newly_active);
        }

        #[cfg(feature = "bluetooth")]
        if newly_active.contains(DomainSet::BLUETOOTH)
            && self.config.backends().iter().any(|b| b == "bluetooth")
        {
            let backend = self.bluetooth_slot.get_or_init(|| {
                Arc::new(crate::bluetooth::BluetoothBackend::new(
                    self.exec.clone(),
                    self.bus.clone(),
                    Arc::clone(&self.hub),
                    Arc::clone(&self.caps),
                    self.config.clone(),
                ))
            });
            backend.activate_domains(newly_active);
        }
    }

    fn on_domains_deactivated(&self, newly_inactive: DomainSet) {
        #[cfg(feature = "power")]
        if newly_inactive.intersects(DomainSet::POWER | DomainSet::POWER_PLAN)
            && let Some(backend) = self.power_slot.get()
        {
            backend.deactivate_domains(newly_inactive);
        }

        #[cfg(feature = "bluetooth")]
        if newly_inactive.contains(DomainSet::BLUETOOTH)
            && let Some(backend) = self.bluetooth_slot.get()
        {
            backend.deactivate_domains(newly_inactive);
        }
    }
}
