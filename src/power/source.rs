//! Power-plan source selection state machine (`CORE-002` fixed detection order).

use crate::power::PlanSourceKind;

/// Instantaneous availability of the three `CORE-002` power-plan sources.
///
/// ```
/// use ouro_system::power::SourceAvailability;
///
/// let avail = SourceAvailability {
///     ppd_owned: false,
///     platform_profile_present: true,
///     upower_owned: true,
/// };
/// assert!(avail.platform_profile_present);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceAvailability {
    /// Whether `org.freedesktop.UPower.PowerProfiles` or `net.hadess.PowerProfiles` has a bus owner.
    pub ppd_owned: bool,
    /// Whether the configured ACPI `platform_profile` sysfs attribute exists.
    pub platform_profile_present: bool,
    /// Whether `org.freedesktop.UPower` has a bus owner.
    pub upower_owned: bool,
}

/// Pure source-selection state machine enforcing the fixed `CORE-002` priority order:
/// `PowerProfilesDaemon` -> `PlatformProfile` -> `UPowerAc` -> `None`.
///
/// `system.power.plan_sources` may only remove entries; it can never reorder them.
///
/// ```
/// use ouro_system::power::{PlanSourceKind, SourceAvailability, SourceSelector};
///
/// let sel = SourceSelector::new(&["upower_ac".to_owned(), "ppd".to_owned()]);
/// let avail = SourceAvailability {
///     ppd_owned: true,
///     platform_profile_present: true,
///     upower_owned: true,
/// };
/// assert_eq!(sel.select(avail), Some(PlanSourceKind::PowerProfilesDaemon));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceSelector {
    allow_ppd: bool,
    allow_platform_profile: bool,
    allow_upower_ac: bool,
}

impl SourceSelector {
    /// Construct a selector from `system.power.plan_sources`.
    #[must_use]
    pub fn new(configured_sources: &[String]) -> Self {
        let mut allow_ppd = false;
        let mut allow_platform_profile = false;
        let mut allow_upower_ac = false;
        for entry in configured_sources {
            match entry.as_str() {
                "ppd" => allow_ppd = true,
                "platform_profile" => allow_platform_profile = true,
                "upower_ac" => allow_upower_ac = true,
                _ => {}
            }
        }
        Self {
            allow_ppd,
            allow_platform_profile,
            allow_upower_ac,
        }
    }

    /// Return whether `ppd` is enabled in configuration.
    #[must_use]
    pub const fn allows_ppd(&self) -> bool {
        self.allow_ppd
    }

    /// Return whether `platform_profile` is enabled in configuration.
    #[must_use]
    pub const fn allows_platform_profile(&self) -> bool {
        self.allow_platform_profile
    }

    /// Return whether `upower_ac` is enabled in configuration.
    #[must_use]
    pub const fn allows_upower_ac(&self) -> bool {
        self.allow_upower_ac
    }

    /// Select the active [`PlanSourceKind`] according to the fixed `CORE-002` order.
    #[must_use]
    pub const fn select(&self, avail: SourceAvailability) -> Option<PlanSourceKind> {
        if self.allow_ppd && avail.ppd_owned {
            Some(PlanSourceKind::PowerProfilesDaemon)
        } else if self.allow_platform_profile && avail.platform_profile_present {
            Some(PlanSourceKind::PlatformProfile)
        } else if self.allow_upower_ac && avail.upower_owned {
            Some(PlanSourceKind::UPowerAc)
        } else {
            None
        }
    }
}
