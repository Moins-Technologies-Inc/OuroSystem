//! Power backend base traits, plain data types, and Slice 1 implementation (`CORE-012e`, R18).

use std::time::Duration;

use crate::{Permission, SystemError};

pub mod backend;
pub mod battery;
pub mod logind;
pub mod normalise;
pub mod plan_sysfs;
pub mod source;
pub mod watchers;

pub use backend::PowerBackend;
pub use battery::{
    ClassifiedBattery, classify_sysfs_power_supply, map_upower_charge_state,
    map_upower_warning_level, parse_upower_device_props, parse_upower_props_seed,
    scan_sysfs_batteries,
};
pub use logind::{parse_can_permission, power_action_config_name};
pub use normalise::{
    MAX_RAW_PLAN_BYTES, PlanNormaliser, parse_plan_name, parse_platform_profile_bytes,
};
pub use plan_sysfs::{
    PlanSysfs, PlatformProfileCallbacks, PlatformProfileWatchGuard, RealPlanSysfs,
    spawn_platform_profile_watch,
};
pub use source::{SourceAvailability, SourceSelector};
pub use watchers::PowerDomainGuard;

/// Normalised power plan names (`CORE-002` / `CORE-012e`, R18).
///
/// ```
/// use ouro_system::power::PowerPlan;
///
/// assert_ne!(PowerPlan::Performance, PowerPlan::PowerSaver);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerPlan {
    /// Maximum performance profile.
    Performance,
    /// Balanced profile.
    Balanced,
    /// Low-power / power-saver profile.
    PowerSaver,
}

/// Active source of the host's power plan reading (CORE-002 fixed priority order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanSourceKind {
    /// `power-profiles-daemon` (only when already owned, never activated).
    PowerProfilesDaemon,
    /// ACPI `/sys/firmware/acpi/platform_profile` sysfs attribute (`POLLPRI`).
    PlatformProfile,
    /// UPower `OnBattery` fallback.
    UPowerAc,
}

/// Power plan reading preserving the raw value (`INTERFACES.md` R18).
///
/// `plan` is `None` ("no plan") for `custom` or unmapped values; consumers such as `ouro-gpu`
/// keep their current decision on `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanReading {
    /// Normalised plan, or `None` when raw value is `custom` or unmapped.
    pub plan: Option<PowerPlan>,
    /// Trimmed raw value reported by `source` (bounded to 32 bytes).
    pub raw: Box<str>,
    /// Source that produced this reading.
    pub source: PlanSourceKind,
}

/// Narrow power-plan source trait consumed by `ouro-gpu` / `ouro-render` (`CORE-002`, R18).
pub trait PlanSource: Send + Sync {
    /// Bounded read of the current power plan from the active source.
    fn current(&self) -> Result<PlanReading, SystemError>;
    /// Currently active plan source, or `None` if no source exists on this host.
    fn active_source(&self) -> Option<PlanSourceKind>;
    /// Whether this host has at least one system battery (CORE-002 laptop detection).
    fn has_system_battery(&self) -> Result<bool, SystemError>;
}

/// Power plan choice passed to plan setters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanChoice {
    /// Explicit normalised power plan.
    Plan(PowerPlan),
    /// Automatic mode (for TLP `tlp start`).
    Automatic,
}

/// Session power actions offered through `logind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerAction {
    /// Suspend to RAM.
    Suspend,
    /// Hibernate to disk.
    Hibernate,
    /// Hybrid sleep.
    HybridSleep,
    /// Suspend then hibernate.
    SuspendThenHibernate,
    /// Default sleep action.
    Sleep,
    /// Power off the machine.
    PowerOff,
    /// Reboot the machine.
    Reboot,
}

/// Battery device classification (system battery vs peripherals).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BatteryKind {
    /// System / laptop battery (`PowerSupply == true && Type == Battery`).
    System,
    /// Wireless mouse battery.
    Mouse,
    /// Wireless keyboard battery.
    Keyboard,
    /// Wireless headset battery.
    Headset,
    /// Other peripheral battery.
    Other,
}

/// Battery charge state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargeState {
    /// Unknown state.
    Unknown,
    /// Charging.
    Charging,
    /// Discharging.
    Discharging,
    /// Empty.
    Empty,
    /// Fully charged.
    FullyCharged,
    /// Pending charge.
    PendingCharge,
    /// Pending discharge.
    PendingDischarge,
}

/// UPower battery warning level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningLevel {
    /// No warning.
    None,
    /// Low battery warning.
    Low,
    /// Critical battery warning.
    Critical,
    /// Action-imminent battery level.
    Action,
}

/// Summary of a system or peripheral battery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battery {
    /// Battery category.
    pub kind: BatteryKind,
    /// Salted hash of the peripheral model string (never plain serials).
    pub model_hash: u64,
    /// Charge percentage (0..=100).
    pub percent: u8,
    /// Current charge state.
    pub state: ChargeState,
    /// Estimated time until empty, if discharging.
    pub time_to_empty: Option<Duration>,
    /// Estimated time until full, if charging.
    pub time_to_full: Option<Duration>,
    /// Warning level.
    pub warning: WarningLevel,
}

/// Laptop lid state and policy from `logind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LidState {
    /// Whether the lid is currently closed.
    pub closed: bool,
    /// Configured `HandleLidSwitch` policy string.
    pub handle_lid_switch: Box<str>,
    /// Whether a lid-switch inhibitor is active.
    pub inhibited: bool,
}

/// Active `logind` sleep/shutdown inhibitor summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inhibitor {
    /// Colon-separated `what` lock types (for example `sleep:handle-lid-switch`).
    pub what: Box<str>,
    /// Application or service holding the lock.
    pub who: String,
    /// Reason string (sanitised).
    pub why: String,
    /// Lock mode (`block` or `delay`).
    pub mode: Box<str>,
    /// Owner UID.
    pub uid: u32,
    /// Owner PID.
    pub pid: u32,
}

/// RAII guard holding a `logind` lid-switch inhibitor fd (released on drop).
pub struct LidInhibitor {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl LidInhibitor {
    /// Construct a lid inhibitor guard with a release callback invoked on drop.
    #[must_use]
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }
}

impl std::fmt::Debug for LidInhibitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LidInhibitor").finish_non_exhaustive()
    }
}

impl Drop for LidInhibitor {
    fn drop(&mut self) {
        if let Some(cb) = self.on_drop.take() {
            cb();
        }
    }
}

/// Full snapshot of power state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerState {
    /// Whether the system is running on battery.
    pub on_battery: bool,
    /// Aggregate system battery, if present.
    pub battery: Option<Battery>,
    /// Peripheral batteries (never influence `on_battery` or `battery`).
    pub peripherals: Vec<Battery>,
    /// Current power plan reading, if any source exists.
    pub plan: Option<PlanReading>,
    /// Laptop lid state, if a lid is present.
    pub lid: Option<LidState>,
    /// Available power actions and their `logind` permissions.
    pub actions: Vec<(PowerAction, Permission)>,
}

/// Change events emitted by the power backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerEvent {
    /// Power plan value changed.
    Plan(PlanReading),
    /// Active power-plan source changed.
    PlanSource(Option<PlanSourceKind>),
    /// AC / battery transition.
    OnBattery(bool),
    /// Battery charge percentage or state changed.
    Battery {
        /// Battery category.
        kind: BatteryKind,
        /// Charge percentage.
        percent: u8,
        /// Charge state.
        state: ChargeState,
    },
    /// Peripheral battery list changed.
    PeripheralsChanged,
    /// Laptop lid opened (`false`) or closed (`true`).
    Lid(bool),
    /// `logind` `PrepareForSleep(entering)` (`false` triggers post-resume GPU re-check).
    PrepareForSleep(bool),
    /// `logind` `PrepareForShutdown(entering)`.
    PrepareForShutdown(bool),
    /// Low-battery warning level changed.
    Low(WarningLevel),
}

/// Synchronous, event-driven power backend trait (`CORE-012e`).
pub trait Power: PlanSource {
    /// Return a fresh, bounded snapshot of power state.
    fn snapshot(&self) -> Result<PowerState, SystemError>;
    /// Tokenless power-plan setter (`ppd` works; `privileged` returns `ConfirmationRequired { Missing }`
    /// or `Unsupported` without feature `privileged`; `helper` returns `SeparatePathRequired { command: None }`).
    fn set_plan_tokenless(&self, choice: PlanChoice) -> Result<(), SystemError>;
    /// Plan choices supported by the active setter.
    fn plan_choices(&self) -> Vec<PlanChoice>;
    /// Query `logind` `Can*` permission for a power action.
    fn can(&self, action: PowerAction) -> Result<Permission, SystemError>;
    /// Perform a `logind` power action (`CallOpts::interactive()`).
    fn perform(&self, action: PowerAction) -> Result<(), SystemError>;
    /// List active `logind` sleep/shutdown inhibitors.
    fn inhibitors(&self) -> Result<Vec<Inhibitor>, SystemError>;
    /// Acquire an RAII `logind` lid-switch inhibitor.
    fn inhibit_lid_switch(&self, why: &str) -> Result<LidInhibitor, SystemError>;
}

/// Confirmation-aware power backend extension trait (`CORE-012e`, feature `confirm`).
#[cfg(feature = "confirm")]
pub trait PowerConfirm: Power {
    /// Set the active power plan via the configured setter (`CORE-012e`, R19).
    ///
    /// - `helper` (`Risky`): returns `SeparatePathRequired { command }` with `/usr/bin/tlp <mode>`
    ///   before any spawn or token check.
    /// - `privileged`: requires a valid [`crate::ConfirmedAction`] for `ActionTarget::PowerPlan(choice)`.
    /// - `ppd`: needs no token (a supplied token is still verified).
    fn set_plan(
        &self,
        choice: PlanChoice,
        confirmed: Option<crate::ConfirmedAction>,
    ) -> Result<(), SystemError>;
}
