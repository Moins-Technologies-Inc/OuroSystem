//! Concrete `PowerBackend` implementing [`PlanSource`] and [`Power`] (`CORE-012e` Slice 1).

use std::path::{Path, PathBuf};
#[cfg(not(feature = "privileged"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ouro_ipc::{Bus, CallOpts, Target};
use ouro_runtime::Exec;

use crate::caps::CapabilityTracker;
use crate::config::SystemConfig;
use crate::dbus::{call_no_auto_start, get_all_retry, get_prop_retry, set_prop_no_retry};
#[cfg(feature = "privileged")]
use crate::error::ConfirmationReason;
use crate::error::{AbsentReason, SystemError};
use crate::hub::{EventKey, Hub};
use crate::power::battery::{parse_upower_device_props, scan_sysfs_batteries};
use crate::power::logind;
use crate::power::normalise::{PlanNormaliser, parse_platform_profile_bytes};
use crate::power::plan_sysfs::{PlanSysfs, RealPlanSysfs};
use crate::power::source::{SourceAvailability, SourceSelector};
use crate::power::watchers::PowerWatchers;
use crate::power::{
    Battery, ChargeState, Inhibitor, LidInhibitor, PlanChoice, PlanReading, PlanSource,
    PlanSourceKind, Power, PowerAction, PowerEvent, PowerPlan, PowerState, WarningLevel,
};
use crate::power_config::PlanSetterKind;
use crate::{Backend, CapState, DegradeReason, DomainSet, Event, Permission};

pub(crate) const PPD_PRIMARY_DEST: &str = "org.freedesktop.UPower.PowerProfiles";
pub(crate) const PPD_PRIMARY_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
pub(crate) const PPD_PRIMARY_IFACE: &str = "org.freedesktop.UPower.PowerProfiles";

pub(crate) const PPD_LEGACY_DEST: &str = "net.hadess.PowerProfiles";
pub(crate) const PPD_LEGACY_PATH: &str = "/net/hadess/PowerProfiles";
pub(crate) const PPD_LEGACY_IFACE: &str = "net.hadess.PowerProfiles";

pub(crate) const UPOWER_DEST: &str = "org.freedesktop.UPower";
pub(crate) const UPOWER_PATH: &str = "/org/freedesktop/UPower";
pub(crate) const UPOWER_IFACE: &str = "org.freedesktop.UPower";
const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";

const UPOWER_TARGET: Target<'static> = Target {
    dest: UPOWER_DEST,
    path: UPOWER_PATH,
    iface: UPOWER_IFACE,
    what: "power",
};

const DEFAULT_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";

const ALL_POWER_ACTIONS: [PowerAction; 7] = [
    PowerAction::Suspend,
    PowerAction::Hibernate,
    PowerAction::HybridSleep,
    PowerAction::SuspendThenHibernate,
    PowerAction::Sleep,
    PowerAction::PowerOff,
    PowerAction::Reboot,
];

/// Concrete `CORE-012e` Slice 1 power backend implementing [`PlanSource`] and [`Power`].
pub struct PowerBackend {
    pub(crate) exec: Exec,
    pub(crate) bus: Bus,
    pub(crate) hub: Arc<Hub>,
    pub(crate) caps: Arc<CapabilityTracker>,
    pub(crate) config: SystemConfig,
    pub(crate) normaliser: Arc<PlanNormaliser>,
    selector: SourceSelector,
    pub(crate) sysfs: Arc<dyn PlanSysfs>,
    sysfs_power_supply_root: PathBuf,
    active_source_cache: Mutex<Option<PlanSourceKind>>,
    active_lid_inhibitors: Arc<AtomicUsize>,
    #[cfg(not(feature = "privileged"))]
    warned_priv_unsupported: AtomicBool,
    #[cfg(feature = "confirm")]
    confirm_limits: crate::confirm::system::ConfirmLimitsState,
    pub(crate) watchers: Mutex<PowerWatchers>,
}

impl std::fmt::Debug for PowerBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PowerBackend")
            .field("active_source", &self.cached_active_source())
            .finish_non_exhaustive()
    }
}

impl PowerBackend {
    #[cfg(feature = "confirm")]
    #[must_use]
    pub(crate) fn with_confirm_limits(
        mut self,
        limits: crate::confirm::system::ConfirmLimitsState,
    ) -> Self {
        self.confirm_limits = limits;
        self
    }

    /// Construct a production [`PowerBackend`] backed by real sysfs and the shared system bus.
    #[must_use]
    pub fn new(
        exec: Exec,
        bus: Bus,
        hub: Arc<Hub>,
        caps: Arc<CapabilityTracker>,
        config: SystemConfig,
    ) -> Self {
        Self::new_with_seams(
            exec,
            bus,
            hub,
            caps,
            config,
            Arc::new(RealPlanSysfs),
            PathBuf::from(DEFAULT_POWER_SUPPLY_ROOT),
        )
    }

    /// Construct a [`PowerBackend`] with injectable [`PlanSysfs`] and `/sys/class/power_supply`
    /// seams for hermetic testing.
    #[must_use]
    pub fn new_with_seams(
        exec: Exec,
        bus: Bus,
        hub: Arc<Hub>,
        caps: Arc<CapabilityTracker>,
        config: SystemConfig,
        sysfs: Arc<dyn PlanSysfs>,
        sysfs_power_supply_root: PathBuf,
    ) -> Self {
        let resolved_helper = resolve_helper_path(config.power().helper());
        tracing::info!(
            target: "ouro_system",
            path = %resolved_helper.display(),
            "resolved power helper path"
        );
        let normaliser = Arc::new(PlanNormaliser::new(
            config.power().plan_map().clone(),
            config.power().ac_fallback().clone(),
        ));
        let selector = SourceSelector::new(config.power().plan_sources());
        Self {
            exec,
            bus,
            hub,
            caps,
            config,
            normaliser,
            selector,
            sysfs,
            sysfs_power_supply_root,
            active_source_cache: Mutex::new(None),
            active_lid_inhibitors: Arc::new(AtomicUsize::new(0)),
            #[cfg(not(feature = "privileged"))]
            warned_priv_unsupported: AtomicBool::new(false),
            #[cfg(feature = "confirm")]
            confirm_limits: crate::confirm::system::ConfirmLimitsState::untrusted(),
            watchers: Mutex::new(PowerWatchers::default()),
        }
    }

    fn retries(&self) -> u8 {
        *self.config.retry().reads()
    }

    fn max_text_chars(&self) -> usize {
        usize::from(*self.config.limits().max_text_chars())
    }

    pub(crate) fn profile_path(&self) -> &Path {
        Path::new(self.config.power().platform_profile_path())
    }

    pub(crate) fn cached_active_source(&self) -> Option<PlanSourceKind> {
        *self
            .active_source_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_cached_active_source(&self, next: Option<PlanSourceKind>) -> Option<PlanSourceKind> {
        let mut guard = self
            .active_source_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = *guard;
        *guard = next;
        prev
    }

    /// Return the currently owned `power-profiles-daemon` target without ever activating it.
    fn owned_ppd_target(&self) -> Result<Option<Target<'static>>, SystemError> {
        if self
            .bus
            .name_has_owner(PPD_PRIMARY_DEST)
            .map_err(SystemError::from)?
        {
            return Ok(Some(Target {
                dest: PPD_PRIMARY_DEST,
                path: PPD_PRIMARY_PATH,
                iface: PPD_PRIMARY_IFACE,
                what: "power",
            }));
        }
        if self
            .bus
            .name_has_owner(PPD_LEGACY_DEST)
            .map_err(SystemError::from)?
        {
            return Ok(Some(Target {
                dest: PPD_LEGACY_DEST,
                path: PPD_LEGACY_PATH,
                iface: PPD_LEGACY_IFACE,
                what: "power",
            }));
        }
        Ok(None)
    }

    /// Detect the active power-plan source in fixed `CORE-002` order without activating any daemon.
    pub(crate) fn detect_source(&self) -> Result<Option<PlanSourceKind>, SystemError> {
        let _span = ouro_runtime::perf_span!("power.plan_detect").entered();
        let ppd_owned = if self.selector.allows_ppd() {
            self.owned_ppd_target()?.is_some()
        } else {
            false
        };
        let platform_profile_present = if self.selector.allows_platform_profile() {
            self.sysfs.exists(self.profile_path())
        } else {
            false
        };
        let upower_owned = if self.selector.allows_upower_ac() {
            self.bus
                .name_has_owner(UPOWER_DEST)
                .map_err(SystemError::from)?
        } else {
            false
        };

        let chosen = self.selector.select(SourceAvailability {
            ppd_owned,
            platform_profile_present,
            upower_owned,
        });
        tracing::debug!(
            target: "ouro_system",
            source = ?chosen,
            ppd_owned,
            platform_profile_present,
            upower_owned,
            "detected power plan source"
        );
        self.set_cached_active_source(chosen);
        Ok(chosen)
    }

    pub(crate) fn read_from_source(
        &self,
        source: PlanSourceKind,
    ) -> Result<PlanReading, SystemError> {
        match source {
            PlanSourceKind::PowerProfilesDaemon => {
                let Some(target) = self.owned_ppd_target()? else {
                    return Err(SystemError::Absent {
                        what: "power",
                        reason: AbsentReason::NotRunning,
                    });
                };
                let raw: String =
                    get_prop_retry(&self.bus, &target, "ActiveProfile", self.retries())?;
                Ok(self.normaliser.normalise(source, &raw))
            }
            PlanSourceKind::PlatformProfile => {
                let bytes = self.sysfs.read_profile(self.profile_path())?;
                let raw = parse_platform_profile_bytes(&bytes).unwrap_or_default();
                Ok(self.normaliser.normalise(source, &raw))
            }
            PlanSourceKind::UPowerAc => {
                let on_battery: bool =
                    get_prop_retry(&self.bus, &UPOWER_TARGET, "OnBattery", self.retries())?;
                let raw = if on_battery { "battery" } else { "ac" };
                Ok(self.normaliser.normalise(source, raw))
            }
        }
    }

    pub(crate) fn redetect_and_emit(self: &Arc<Self>) {
        let prev = self.cached_active_source();
        let next = self.detect_source().ok().flatten();
        if next != prev {
            tracing::warn!(
                target: "ouro_system",
                from = ?prev,
                to = ?next,
                "power plan source changed"
            );
            self.hub.publish(
                DomainSet::POWER_PLAN | DomainSet::POWER,
                EventKey::global(Backend::Power, "plan_source"),
                Event::Power(PowerEvent::PlanSource(next)),
            );
            if let Some(src) = next
                && let Ok(reading) = self.read_from_source(src)
            {
                self.hub.publish(
                    DomainSet::POWER_PLAN | DomainSet::POWER,
                    EventKey::global(Backend::Power, "plan"),
                    Event::Power(PowerEvent::Plan(reading)),
                );
            }
            self.refresh_sysfs_watcher_for(next);
        }
    }

    fn set_ppd_profile(&self, choice: PlanChoice) -> Result<(), SystemError> {
        let profile = match choice {
            PlanChoice::Plan(PowerPlan::Performance) => "performance",
            PlanChoice::Plan(PowerPlan::Balanced) => "balanced",
            PlanChoice::Plan(PowerPlan::PowerSaver) => "power-saver",
            PlanChoice::Automatic => {
                return Err(SystemError::Unsupported { what: "power" });
            }
        };
        let Some(target) = self.owned_ppd_target()? else {
            return Err(SystemError::Absent {
                what: "power",
                reason: AbsentReason::NotRunning,
            });
        };
        set_prop_no_retry(
            &self.bus,
            &target,
            "ActiveProfile",
            zbus::Variant::from(profile),
            CallOpts::interactive(),
        )
    }

    fn enumerate_upower_devices(&self) -> Result<Vec<zbus::OwnedObjectPath>, SystemError> {
        let attempts = usize::from(self.retries()).saturating_add(1);
        let mut last_err = None;
        for attempt in 0..attempts {
            match call_no_auto_start::<(), Vec<zbus::OwnedObjectPath>>(
                &self.bus,
                &UPOWER_TARGET,
                "EnumerateDevices",
                &(),
                CallOpts::DEFAULT,
            ) {
                Ok(paths) => return Ok(paths),
                Err(err) => {
                    if matches!(err, SystemError::Timeout { .. }) && attempt + 1 < attempts {
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Err(last_err.unwrap_or(SystemError::Timeout { op: "power" }))
    }

    fn read_upower_batteries(
        &self,
    ) -> Result<(Option<Battery>, Vec<Battery>, bool, bool), SystemError> {
        let root_props = get_all_retry(&self.bus, &UPOWER_TARGET, self.retries())?;
        let on_battery_raw = root_props
            .get("OnBattery")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);
        let lid_present = root_props
            .get("LidIsPresent")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);

        let paths = self.enumerate_upower_devices()?;
        let low_pct = *self.config.power().low_battery_percent();
        let show_peripherals = *self.config.power().show_peripherals();

        let mut system_bats = Vec::new();
        let mut peripherals = Vec::new();

        for obj_path in paths {
            let target = Target {
                dest: UPOWER_DEST,
                path: obj_path.as_str(),
                iface: UPOWER_DEVICE_IFACE,
                what: "power",
            };
            let Ok(props) = get_all_retry(&self.bus, &target, self.retries()) else {
                continue;
            };
            if let Some(classified) = parse_upower_device_props(&props, low_pct) {
                if classified.is_system_battery {
                    system_bats.push(classified.battery);
                } else if show_peripherals {
                    peripherals.push(classified.battery);
                }
            }
        }

        let aggregate = if system_bats.len() > 1 {
            self.read_upower_display_device(low_pct)
                .ok()
                .flatten()
                .or_else(|| system_bats.into_iter().next())
        } else {
            system_bats.into_iter().next()
        };

        let on_battery = aggregate.is_some() && on_battery_raw;
        Ok((aggregate, peripherals, on_battery, lid_present))
    }

    fn read_upower_display_device(&self, low_pct: u8) -> Result<Option<Battery>, SystemError> {
        let disp_path: zbus::OwnedObjectPath = call_no_auto_start(
            &self.bus,
            &UPOWER_TARGET,
            "GetDisplayDevice",
            &(),
            CallOpts::DEFAULT,
        )?;
        let target = Target {
            dest: UPOWER_DEST,
            path: disp_path.as_str(),
            iface: UPOWER_DEVICE_IFACE,
            what: "power",
        };
        let props = get_all_retry(&self.bus, &target, self.retries())?;
        Ok(parse_upower_device_props(&props, low_pct).map(|c| c.battery))
    }
}

impl PlanSource for PowerBackend {
    fn current(&self) -> Result<PlanReading, SystemError> {
        let Some(source) = self.detect_source()? else {
            return Err(SystemError::Absent {
                what: "power",
                reason: AbsentReason::NoDevice,
            });
        };
        match self.read_from_source(source) {
            Ok(reading) => Ok(reading),
            Err(SystemError::Absent {
                reason: AbsentReason::NotRunning,
                ..
            }) if source == PlanSourceKind::PowerProfilesDaemon => {
                let Some(fallback) = self.detect_source()? else {
                    return Err(SystemError::Absent {
                        what: "power",
                        reason: AbsentReason::NoDevice,
                    });
                };
                self.read_from_source(fallback)
            }
            Err(err) => Err(err),
        }
    }

    fn active_source(&self) -> Option<PlanSourceKind> {
        match self.detect_source() {
            Ok(src) => src,
            Err(_) => self.cached_active_source(),
        }
    }

    fn has_system_battery(&self) -> Result<bool, SystemError> {
        let upower_owned = self
            .bus
            .name_has_owner(UPOWER_DEST)
            .map_err(SystemError::from)?;
        if upower_owned {
            let paths = self.enumerate_upower_devices()?;
            let low_pct = *self.config.power().low_battery_percent();
            for obj_path in paths {
                let target = Target {
                    dest: UPOWER_DEST,
                    path: obj_path.as_str(),
                    iface: UPOWER_DEVICE_IFACE,
                    what: "power",
                };
                if let Ok(props) = get_all_retry(&self.bus, &target, self.retries())
                    && parse_upower_device_props(&props, low_pct)
                        .is_some_and(|c| c.is_system_battery)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        } else {
            let (sys_bat, _) = scan_sysfs_batteries(
                &self.sysfs_power_supply_root,
                *self.config.power().low_battery_percent(),
            )?;
            Ok(sys_bat.is_some())
        }
    }
}

impl Power for PowerBackend {
    fn snapshot(&self) -> Result<PowerState, SystemError> {
        let _span = ouro_runtime::perf_span!("power.snapshot").entered();
        let upower_owned = self
            .bus
            .name_has_owner(UPOWER_DEST)
            .map_err(SystemError::from)?;

        let (battery, peripherals, on_battery, lid_present) = if upower_owned {
            self.read_upower_batteries()?
        } else {
            self.caps.set_state(
                Backend::Power,
                CapState::Degraded(DegradeReason::new("upower absent; sysfs fallback")),
            );
            let (sys_bat, mut periph) = scan_sysfs_batteries(
                &self.sysfs_power_supply_root,
                *self.config.power().low_battery_percent(),
            )?;
            if !*self.config.power().show_peripherals() {
                periph.clear();
            }
            let on_bat = sys_bat
                .as_ref()
                .is_some_and(|b| matches!(b.state, ChargeState::Discharging | ChargeState::Empty));
            (sys_bat, periph, on_bat, false)
        };

        let plan = self.current().ok();
        let local_inhibited = self.active_lid_inhibitors.load(Ordering::Acquire) > 0;
        let lid = logind::read_lid_state(
            &self.bus,
            self.retries(),
            lid_present,
            local_inhibited,
            self.max_text_chars(),
        );

        let mut actions = Vec::new();
        for action in ALL_POWER_ACTIONS {
            let name = logind::power_action_config_name(action);
            if self.config.power().actions().iter().any(|a| a == name)
                && let Ok(perm) = self.can(action)
            {
                actions.push((action, perm));
            }
        }

        if let Some(ref bat) = battery
            && bat.warning != WarningLevel::None
        {
            tracing::debug!(
                target: "ouro_system",
                warning = ?bat.warning,
                percent = bat.percent,
                "system battery warning active"
            );
        }

        Ok(PowerState {
            on_battery,
            battery,
            peripherals,
            plan,
            lid,
            actions,
        })
    }

    fn set_plan_tokenless(&self, choice: PlanChoice) -> Result<(), SystemError> {
        let setter = *self.config.power().plan_setter();
        let _span = ouro_runtime::perf_span!("power.set_plan", setter = ?setter).entered();

        match setter {
            PlanSetterKind::Helper => Err(SystemError::SeparatePathRequired { command: None }),
            PlanSetterKind::Privileged => {
                #[cfg(feature = "privileged")]
                {
                    Err(SystemError::ConfirmationRequired {
                        reason: ConfirmationReason::Missing,
                    })
                }
                #[cfg(not(feature = "privileged"))]
                {
                    if !self.warned_priv_unsupported.swap(true, Ordering::AcqRel) {
                        tracing::warn!(
                            target: "ouro_system",
                            setter = "privileged",
                            reason = "feature privileged not compiled",
                            "power plan setter unavailable in this build"
                        );
                    }
                    Err(SystemError::Unsupported { what: "power" })
                }
            }
            PlanSetterKind::None => Err(SystemError::Unsupported { what: "power" }),
            PlanSetterKind::Ppd => self.set_ppd_profile(choice),
            PlanSetterKind::Auto => {
                if self.owned_ppd_target()?.is_some() {
                    return self.set_ppd_profile(choice);
                }
                #[cfg(feature = "privileged")]
                {
                    if self
                        .bus
                        .name_has_owner("tech.moins.Ouro.Privileged")
                        .unwrap_or(false)
                    {
                        return Err(SystemError::ConfirmationRequired {
                            reason: ConfirmationReason::Missing,
                        });
                    }
                }
                Err(SystemError::Unsupported { what: "power" })
            }
        }
    }

    fn plan_choices(&self) -> Vec<PlanChoice> {
        let setter = *self.config.power().plan_setter();
        let ppd_choices = || {
            vec![
                PlanChoice::Plan(PowerPlan::Performance),
                PlanChoice::Plan(PowerPlan::Balanced),
                PlanChoice::Plan(PowerPlan::PowerSaver),
            ]
        };
        match setter {
            PlanSetterKind::None | PlanSetterKind::Helper => Vec::new(),
            PlanSetterKind::Ppd => {
                if self.owned_ppd_target().ok().flatten().is_some() {
                    ppd_choices()
                } else {
                    Vec::new()
                }
            }
            PlanSetterKind::Privileged => {
                #[cfg(feature = "privileged")]
                {
                    vec![
                        PlanChoice::Plan(PowerPlan::Performance),
                        PlanChoice::Plan(PowerPlan::Balanced),
                        PlanChoice::Plan(PowerPlan::PowerSaver),
                        PlanChoice::Automatic,
                    ]
                }
                #[cfg(not(feature = "privileged"))]
                {
                    Vec::new()
                }
            }
            PlanSetterKind::Auto => {
                if self.owned_ppd_target().ok().flatten().is_some() {
                    ppd_choices()
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn can(&self, action: PowerAction) -> Result<Permission, SystemError> {
        logind::can(&self.bus, action, self.retries())
    }

    fn perform(&self, action: PowerAction) -> Result<(), SystemError> {
        logind::perform(&self.bus, action, self.config.power().actions())
    }

    fn inhibitors(&self) -> Result<Vec<Inhibitor>, SystemError> {
        logind::list_inhibitors(&self.bus, self.retries(), self.max_text_chars())
    }

    fn inhibit_lid_switch(&self, why: &str) -> Result<LidInhibitor, SystemError> {
        logind::inhibit_lid_switch(
            &self.bus,
            why,
            self.max_text_chars(),
            Arc::clone(&self.active_lid_inhibitors),
        )
    }
}

fn resolve_helper_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("$HOME/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

#[cfg(feature = "confirm")]
impl super::PowerConfirm for PowerBackend {
    fn set_plan(
        &self,
        choice: PlanChoice,
        confirmed: Option<crate::ConfirmedAction>,
    ) -> Result<(), SystemError> {
        let setter = *self.config.power().plan_setter();
        match setter {
            PlanSetterKind::Helper => Err(SystemError::SeparatePathRequired {
                command: crate::confirm::tlp_console_command(choice),
            }),
            PlanSetterKind::Privileged => {
                let target = crate::ActionTarget::PowerPlan(choice);
                crate::confirm::check_confirmed_action(
                    self.confirm_limits.as_ref(),
                    confirmed.as_ref(),
                    &target,
                )?;
                Err(SystemError::Unsupported { what: "power" })
            }
            PlanSetterKind::Ppd => {
                if let Some(token) = confirmed.as_ref() {
                    let target = crate::ActionTarget::PowerPlan(choice);
                    crate::confirm::check_confirmed_action(
                        self.confirm_limits.as_ref(),
                        Some(token),
                        &target,
                    )?;
                }
                self.set_plan_tokenless(choice)
            }
            PlanSetterKind::Auto => {
                if let Some(token) = confirmed.as_ref() {
                    let target = crate::ActionTarget::PowerPlan(choice);
                    crate::confirm::check_confirmed_action(
                        self.confirm_limits.as_ref(),
                        Some(token),
                        &target,
                    )?;
                    return self.set_plan_tokenless(choice);
                }
                if self.owned_ppd_target()?.is_some() {
                    return self.set_ppd_profile(choice);
                }
                #[cfg(feature = "privileged")]
                {
                    if self
                        .bus
                        .name_has_owner("tech.moins.Ouro.Privileged")
                        .unwrap_or(false)
                    {
                        let target = crate::ActionTarget::PowerPlan(choice);
                        crate::confirm::check_confirmed_action(
                            self.confirm_limits.as_ref(),
                            None,
                            &target,
                        )?;
                    }
                }
                Err(SystemError::Unsupported { what: "power" })
            }
            PlanSetterKind::None => Err(SystemError::Unsupported { what: "power" }),
        }
    }
}
