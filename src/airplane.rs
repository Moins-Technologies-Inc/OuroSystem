//! Airplane mode coordination across NetworkManager and BlueZ (`CORE-012` owner decision 6).
//!
//! Switches radios exclusively through each service's own D-Bus backend (`Network::set_radios`
//! and `Bluetooth::set_powered`), never touches `the kernel rfkill device`, always attempts both services in
//! order regardless of what the first returned, never retries (owner decision 4), and reports
//! each service independently in [`AirplaneReport`].

use std::sync::Mutex;

#[cfg(all(feature = "network", feature = "bluetooth"))]
use crate::bluetooth::{AdapterId, Bluetooth};
#[cfg(feature = "network")]
use crate::network::{Network, Radios};
#[cfg(all(feature = "network", feature = "bluetooth"))]
use crate::{AbsentReason, AirplaneReport, ServiceOutcome, SystemError};

/// Normative user-facing hint when BlueZ reports `org.bluez.Error.Blocked` while leaving
/// airplane mode (`CORE-012` "Airplane mode").
pub const BLUETOOTH_BLOCKED_HINT: &str = "Bluetooth stays blocked by the system radio switch; Ouro does not change it. Unblock it in the system settings or run `rfkill unblock bluetooth` yourself";

#[derive(Debug, Clone)]
struct SavedRadios {
    #[cfg(feature = "network")]
    wifi: bool,
    #[cfg(feature = "network")]
    wwan: bool,
    #[cfg(all(feature = "network", feature = "bluetooth"))]
    adapters: Vec<(AdapterId, bool)>,
}

/// In-memory airplane-mode coordinator remembering pre-airplane radio states for restore.
///
/// ```
/// use ouro_system::airplane::AirplaneCoordinator;
///
/// let coord = AirplaneCoordinator::new();
/// assert!(!coord.has_saved_state());
/// ```
#[derive(Debug, Default)]
pub struct AirplaneCoordinator {
    saved: Mutex<Option<SavedRadios>>,
}

impl AirplaneCoordinator {
    /// Create a fresh coordinator with no saved pre-airplane state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            saved: Mutex::new(None),
        }
    }

    /// Return `true` if pre-airplane radio state is currently saved in memory.
    #[must_use]
    pub fn has_saved_state(&self) -> bool {
        self.saved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// Execute airplane mode `on` or `off` across the provided optional [`Network`] and
    /// [`Bluetooth`] backends, always attempting both in order (`network` then `bluetooth`).
    #[cfg(all(feature = "network", feature = "bluetooth"))]
    #[must_use]
    pub fn set_airplane_mode(
        &self,
        on: bool,
        network: Option<&dyn Network>,
        bluetooth: Option<&dyn Bluetooth>,
    ) -> AirplaneReport {
        if on {
            let mut snapshot_wifi = true;
            let snapshot_wwan = false;
            if let Some(net) = network
                && let Ok(st) = net.snapshot()
            {
                snapshot_wifi = st.wifi_enabled;
            }
            let mut snapshot_adapters = Vec::new();
            if let Some(bt) = bluetooth
                && let Ok(st) = bt.snapshot()
            {
                snapshot_adapters = st.adapters.into_iter().map(|a| (a.id, a.powered)).collect();
            }

            {
                let mut guard = self
                    .saved
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *guard = Some(SavedRadios {
                    wifi: snapshot_wifi,
                    wwan: snapshot_wwan,
                    adapters: snapshot_adapters,
                });
            }

            let net_outcome = match network {
                Some(net) => map_outcome(net.set_radios(Radios {
                    wifi: false,
                    wwan: false,
                })),
                None => ServiceOutcome::Skipped(AbsentReason::Disabled),
            };
            let bt_outcome = match bluetooth {
                Some(bt) => map_outcome(bt.set_powered(None, false)),
                None => ServiceOutcome::Skipped(AbsentReason::Disabled),
            };

            AirplaneReport {
                network: net_outcome,
                bluetooth: bt_outcome,
            }
        } else {
            let saved = self
                .saved
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();

            let net_outcome = match network {
                Some(net) => match &saved {
                    Some(prev) => map_outcome(net.set_radios(Radios {
                        wifi: prev.wifi,
                        wwan: prev.wwan,
                    })),
                    None => map_outcome(net.set_wifi_enabled(true)),
                },
                None => ServiceOutcome::Skipped(AbsentReason::Disabled),
            };

            let bt_outcome = match bluetooth {
                Some(bt) => match &saved {
                    Some(prev) if !prev.adapters.is_empty() => {
                        let mut final_outcome = ServiceOutcome::Done;
                        for (id, was_powered) in &prev.adapters {
                            if *was_powered {
                                let res = map_outcome(bt.set_powered(Some(id), true));
                                if !matches!(res, ServiceOutcome::Done) {
                                    final_outcome = res;
                                }
                            }
                        }
                        final_outcome
                    }
                    _ => map_outcome(bt.set_powered(None, true)),
                },
                None => ServiceOutcome::Skipped(AbsentReason::Disabled),
            };

            AirplaneReport {
                network: net_outcome,
                bluetooth: bt_outcome,
            }
        }
    }
}

#[cfg(all(feature = "network", feature = "bluetooth"))]
fn map_outcome(res: Result<(), SystemError>) -> ServiceOutcome {
    match res {
        Ok(()) => ServiceOutcome::Done,
        Err(SystemError::Absent { reason, .. }) => ServiceOutcome::Skipped(reason),
        Err(err) => ServiceOutcome::Failed(err),
    }
}
