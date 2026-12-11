//! `System::open_with_confirm`, fail-closed confirmation limit state, and `<Backend>Confirm`
//! accessors (`CORE-012`, FD1-confirm).

#[cfg(any(
    feature = "network",
    feature = "power",
    feature = "services",
    feature = "printers",
    feature = "snapshots",
))]
use std::sync::Arc;

use ouro_privileged_client::confirm::{ConfirmLimits, MintError};
use ouro_runtime::Exec;

use crate::{Buses, ConfirmationReason, System, SystemConfig, SystemError};

/// Stored result of `ConfirmLimits::load()` held by [`System`] and confirmation-aware backends.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConfirmLimitsState(Result<ConfirmLimits, MintError>);

impl ConfirmLimitsState {
    /// Fail-closed default used by [`System::open`] under feature `confirm`.
    #[must_use]
    pub(crate) const fn untrusted() -> Self {
        Self(Err(MintError::LimitsUntrusted))
    }

    /// Wrap the caller-supplied `ConfirmLimits::load()` result.
    #[must_use]
    pub(crate) const fn from_result(res: Result<ConfirmLimits, MintError>) -> Self {
        Self(res)
    }

    /// Borrow the trusted [`ConfirmLimits`], or fail closed with `LimitsUntrusted`.
    pub(crate) fn as_ref(&self) -> Result<&ConfirmLimits, MintError> {
        match &self.0 {
            Ok(limits) => Ok(limits),
            Err(err) => Err(*err),
        }
    }
}

impl System {
    /// Construct a `System` handle with the application's `ConfirmLimits::load()` result
    /// (`CORE-012`, FD1-confirm, N5).
    ///
    /// Passing `Err(_)` (or using [`System::open`] in a build with feature `confirm`) fails closed:
    /// every token-taking mutation returns `ConfirmationRequired { reason: LimitsUntrusted }`
    /// before any acting call.
    ///
    /// ```no_run
    /// use ouro_ipc::{Bus, BusKind, IpcConfig};
    /// use ouro_privileged_client::confirm::ConfirmLimits;
    /// use ouro_system::{Buses, System, SystemConfig};
    ///
    /// let exec = ouro_runtime::exec().expect("runtime initialized");
    /// let ipc = IpcConfig::default();
    /// let buses = Buses {
    ///     system: Bus::lazy(&exec, BusKind::System, &ipc),
    ///     session: Bus::lazy(&exec, BusKind::Session, &ipc),
    /// };
    /// let sys = System::open_with_confirm(&exec, buses, &SystemConfig::default(), ConfirmLimits::load());
    /// let _caps = sys.capabilities();
    /// ```
    #[must_use]
    pub fn open_with_confirm(
        exec: &Exec,
        buses: Buses,
        cfg: &SystemConfig,
        confirm: Result<ConfirmLimits, MintError>,
    ) -> Self {
        let mut sys = Self::open(exec, buses, cfg);
        sys.confirm_limits = ConfirmLimitsState::from_result(confirm);
        sys
    }

    /// Borrow the trusted [`ConfirmLimits`] attached to this [`System`], or return
    /// `SystemError::ConfirmationRequired { reason: LimitsUntrusted }` if untrusted.
    pub fn confirm_limits(&self) -> Result<&ConfirmLimits, SystemError> {
        match self.confirm_limits.as_ref() {
            Ok(limits) => Ok(limits),
            Err(err) => {
                tracing::warn!(
                    target: "ouro_system",
                    mint_error = ?err,
                    "system confirmation limits untrusted"
                );
                Err(SystemError::ConfirmationRequired {
                    reason: ConfirmationReason::LimitsUntrusted,
                })
            }
        }
    }

    /// Network confirmation extension backend handle (`None` until `OuroSystem#2` lands).
    #[cfg(feature = "network")]
    #[must_use]
    pub fn network_confirm(&self) -> Option<Arc<dyn crate::network::NetworkConfirm>> {
        None
    }

    /// Power confirmation extension backend handle (`CORE-012e`).
    #[cfg(feature = "power")]
    #[must_use]
    pub fn power_confirm(&self) -> Option<Arc<dyn crate::power::PowerConfirm>> {
        self.power_backend()
            .map(|b| b as Arc<dyn crate::power::PowerConfirm>)
    }

    /// Services confirmation extension backend handle (`None` until `OuroSystem#8` lands).
    #[cfg(feature = "services")]
    #[must_use]
    pub fn services_confirm(&self) -> Option<Arc<dyn crate::services::ServicesConfirm>> {
        None
    }

    /// Printers confirmation extension backend handle (`None` until `OuroSystem#10` lands).
    #[cfg(feature = "printers")]
    #[must_use]
    pub fn printers_confirm(&self) -> Option<Arc<dyn crate::printers::PrintersConfirm>> {
        None
    }

    /// Snapshots confirmation extension backend handle (`None` until `OuroSystem#11` lands).
    #[cfg(feature = "snapshots")]
    #[must_use]
    pub fn snapshots_confirm(&self) -> Option<Arc<dyn crate::snapshots::SnapshotsConfirm>> {
        None
    }
}
