//! Power backend background D-Bus and `POLLPRI` watchers (`CORE-012e` Slice 1).

use std::collections::HashMap;
use std::sync::Arc;

use ouro_ipc::{Event as IpcEvent, SubOpts};
use zbus::OwnedVariant;

use crate::dbus::{DbusRelayGuard, props_changed_match, signal_match, spawn_dbus_relay};
use crate::hub::EventKey;
use crate::power::backend::{
    PPD_LEGACY_DEST, PPD_LEGACY_IFACE, PPD_LEGACY_PATH, PPD_PRIMARY_DEST, PPD_PRIMARY_IFACE,
    PPD_PRIMARY_PATH, PowerBackend, UPOWER_DEST, UPOWER_IFACE, UPOWER_PATH,
};
use crate::power::logind::{LOGIND_DEST, LOGIND_IFACE};
use crate::power::plan_sysfs::{
    PlatformProfileCallbacks, PlatformProfileWatchGuard, spawn_platform_profile_watch,
};
use crate::power::{PlanSourceKind, PowerEvent};
use crate::{Backend, CapState, DegradeReason, DomainSet, Event};

#[derive(Default)]
pub(crate) struct PowerWatchers {
    plan_active: bool,
    power_active: bool,
    plan_dbus_guards: Vec<DbusRelayGuard>,
    power_dbus_guards: Vec<DbusRelayGuard>,
    sysfs_guard: Option<PlatformProfileWatchGuard>,
}

/// RAII guard returned by [`PowerBackend::activate_domain`] that deactivates the watched domain
/// on drop.
pub struct PowerDomainGuard {
    backend: Arc<PowerBackend>,
    domains: DomainSet,
}

impl std::fmt::Debug for PowerDomainGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PowerDomainGuard")
            .field("domains", &self.domains)
            .finish_non_exhaustive()
    }
}

impl Drop for PowerDomainGuard {
    fn drop(&mut self) {
        self.backend.deactivate_domains(self.domains);
    }
}

impl PowerBackend {
    pub(crate) fn refresh_sysfs_watcher_for(self: &Arc<Self>, source: Option<PlanSourceKind>) {
        let mut guard = self
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.plan_active && !guard.power_active {
            guard.sysfs_guard = None;
            return;
        }
        if source == Some(PlanSourceKind::PlatformProfile) {
            if guard.sysfs_guard.is_none() {
                guard.sysfs_guard = self.try_spawn_sysfs_watcher();
            }
        } else {
            guard.sysfs_guard = None;
        }
    }

    fn try_spawn_sysfs_watcher(self: &Arc<Self>) -> Option<PlatformProfileWatchGuard> {
        let hub = Arc::clone(&self.hub);
        let normaliser = Arc::clone(&self.normaliser);
        let backend_vanish = Arc::clone(self);
        let exec_vanish = self.exec.clone();
        let caps_spin = Arc::clone(&self.caps);

        let callbacks = PlatformProfileCallbacks {
            on_change: move |raw| {
                let _span =
                    ouro_runtime::perf_span!("power.plan_event", source = "platform_profile")
                        .entered();
                let reading = normaliser.normalise(PlanSourceKind::PlatformProfile, &raw);
                tracing::info!(
                    target: "ouro_system",
                    source = "platform_profile",
                    plan = ?reading.plan,
                    raw = reading.raw.as_ref(),
                    "power plan changed"
                );
                hub.publish(
                    DomainSet::POWER_PLAN | DomainSet::POWER,
                    EventKey::global(Backend::Power, "plan"),
                    Event::Power(PowerEvent::Plan(reading)),
                );
            },
            on_vanished: move || {
                drop(exec_vanish.blocking("power-plan-redetect", move || {
                    backend_vanish.redetect_and_emit();
                }));
            },
            on_spin_degraded: move || {
                caps_spin.set_state(
                    Backend::Power,
                    CapState::Degraded(DegradeReason::new("no notify")),
                );
            },
        };

        match spawn_platform_profile_watch(
            &self.exec,
            Arc::clone(&self.sysfs),
            self.profile_path(),
            *self.config.power().pollpri_spin_per_s(),
            callbacks,
        ) {
            Ok((_baseline, guard)) => Some(guard),
            Err(err) => {
                tracing::warn!(
                    target: "ouro_system",
                    source = "platform_profile",
                    reason = %err,
                    "failed to start platform_profile watcher"
                );
                None
            }
        }
    }

    /// Activate background watchers for `domains` (`DomainSet::POWER_PLAN` and/or
    /// `DomainSet::POWER`) and return an RAII guard that tears them down on drop.
    #[must_use]
    pub fn activate_domain(self: &Arc<Self>, domains: DomainSet) -> PowerDomainGuard {
        self.activate_domains(domains);
        PowerDomainGuard {
            backend: Arc::clone(self),
            domains,
        }
    }

    /// Start background D-Bus and sysfs watchers for newly active power domains.
    pub fn activate_domains(self: &Arc<Self>, newly_active: DomainSet) {
        let want_plan = newly_active.intersects(DomainSet::POWER_PLAN | DomainSet::POWER);
        let want_power = newly_active.contains(DomainSet::POWER);
        if !want_plan && !want_power {
            return;
        }

        let current_src = self.detect_source().ok().flatten();
        let mut w = self
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if want_plan && !w.plan_active {
            w.plan_active = true;
            self.spawn_plan_dbus_watchers(&mut w.plan_dbus_guards);
            if current_src == Some(PlanSourceKind::PlatformProfile) {
                w.sysfs_guard = self.try_spawn_sysfs_watcher();
            }
        }

        if want_power && !w.power_active {
            w.power_active = true;
            self.spawn_power_dbus_watchers(&mut w.power_dbus_guards);
        }
    }

    /// Tear down background watchers for deactivated power domains.
    pub fn deactivate_domains(&self, newly_inactive: DomainSet) {
        let mut w = self
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if newly_inactive.contains(DomainSet::POWER) {
            w.power_active = false;
            w.power_dbus_guards.clear();
        }
        if newly_inactive.contains(DomainSet::POWER_PLAN) {
            w.plan_active = false;
        }
        if !w.plan_active && !w.power_active {
            w.plan_dbus_guards.clear();
            w.sysfs_guard = None;
        }
    }

    fn spawn_plan_dbus_watchers(self: &Arc<Self>, guards: &mut Vec<DbusRelayGuard>) {
        for bus_name in [PPD_PRIMARY_DEST, PPD_LEGACY_DEST, UPOWER_DEST] {
            if let Ok(sub) = self.bus.watch_name(bus_name) {
                let backend = Arc::clone(self);
                let exec_c = self.exec.clone();
                let hub = Arc::clone(&self.hub);
                guards.push(spawn_dbus_relay(
                    &self.exec,
                    "power-name-watch",
                    Backend::Power,
                    DomainSet::POWER_PLAN | DomainSet::POWER,
                    sub,
                    hub,
                    move |ev| {
                        if matches!(ev, IpcEvent::NameOwner { .. }) {
                            let b = Arc::clone(&backend);
                            drop(exec_c.blocking("power-plan-redetect", move || {
                                b.redetect_and_emit();
                            }));
                        }
                        None
                    },
                ));
            }
        }

        for (dest, path, iface) in [
            (PPD_PRIMARY_DEST, PPD_PRIMARY_PATH, PPD_PRIMARY_IFACE),
            (PPD_LEGACY_DEST, PPD_LEGACY_PATH, PPD_LEGACY_IFACE),
        ] {
            let rule = props_changed_match(dest, Some(path), iface);
            if let Ok(sub) = self.bus.subscribe(rule, SubOpts::default()) {
                let norm = Arc::clone(&self.normaliser);
                guards.push(spawn_dbus_relay(
                    &self.exec,
                    "power-ppd-props",
                    Backend::Power,
                    DomainSet::POWER_PLAN | DomainSet::POWER,
                    sub,
                    Arc::clone(&self.hub),
                    move |ev| {
                        let IpcEvent::Signal(msg) = ev else {
                            return None;
                        };
                        let (_iface, changed, _inv) = msg
                            .body()
                            .deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>()
                            .ok()?;
                        let raw = changed
                            .get("ActiveProfile")
                            .and_then(|v| <&str>::try_from(v).ok())?;
                        let reading = norm.normalise(PlanSourceKind::PowerProfilesDaemon, raw);
                        Some((
                            EventKey::global(Backend::Power, "plan"),
                            Event::Power(PowerEvent::Plan(reading)),
                        ))
                    },
                ));
            }
        }
    }

    fn spawn_power_dbus_watchers(self: &Arc<Self>, guards: &mut Vec<DbusRelayGuard>) {
        let sleep_rule = signal_match(LOGIND_DEST, LOGIND_IFACE, "PrepareForSleep");
        if let Ok(sub) = self.bus.subscribe(sleep_rule, SubOpts::default()) {
            let hub_resync = Arc::clone(&self.hub);
            guards.push(spawn_dbus_relay(
                &self.exec,
                "power-logind-sleep",
                Backend::Power,
                DomainSet::POWER,
                sub,
                Arc::clone(&self.hub),
                move |ev| {
                    let IpcEvent::Signal(msg) = ev else {
                        return None;
                    };
                    let entering: bool = msg.body().deserialize().ok()?;
                    if !entering {
                        hub_resync.publish_resync(Backend::Power);
                    }
                    Some((
                        EventKey::global(Backend::Power, "prepare_for_sleep"),
                        Event::Power(PowerEvent::PrepareForSleep(entering)),
                    ))
                },
            ));
        }

        let shut_rule = signal_match(LOGIND_DEST, LOGIND_IFACE, "PrepareForShutdown");
        if let Ok(sub) = self.bus.subscribe(shut_rule, SubOpts::default()) {
            guards.push(spawn_dbus_relay(
                &self.exec,
                "power-logind-shutdown",
                Backend::Power,
                DomainSet::POWER,
                sub,
                Arc::clone(&self.hub),
                move |ev| {
                    let IpcEvent::Signal(msg) = ev else {
                        return None;
                    };
                    let entering: bool = msg.body().deserialize().ok()?;
                    Some((
                        EventKey::global(Backend::Power, "prepare_for_shutdown"),
                        Event::Power(PowerEvent::PrepareForShutdown(entering)),
                    ))
                },
            ));
        }

        let upower_rule = props_changed_match(UPOWER_DEST, Some(UPOWER_PATH), UPOWER_IFACE);
        if let Ok(sub) = self.bus.subscribe(upower_rule, SubOpts::default()) {
            let hub_extra = Arc::clone(&self.hub);
            guards.push(spawn_dbus_relay(
                &self.exec,
                "power-upower-props",
                Backend::Power,
                DomainSet::POWER,
                sub,
                Arc::clone(&self.hub),
                move |ev| {
                    let IpcEvent::Signal(msg) = ev else {
                        return None;
                    };
                    let (_iface, changed, _inv) = msg
                        .body()
                        .deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>()
                        .ok()?;
                    if let Some(lid) = changed
                        .get("LidIsClosed")
                        .and_then(|v| bool::try_from(v).ok())
                    {
                        hub_extra.publish(
                            DomainSet::POWER,
                            EventKey::global(Backend::Power, "lid"),
                            Event::Power(PowerEvent::Lid(lid)),
                        );
                    }
                    if let Some(on_bat) = changed
                        .get("OnBattery")
                        .and_then(|v| bool::try_from(v).ok())
                    {
                        return Some((
                            EventKey::global(Backend::Power, "on_battery"),
                            Event::Power(PowerEvent::OnBattery(on_bat)),
                        ));
                    }
                    None
                },
            ));
        }

        for member in ["DeviceAdded", "DeviceRemoved"] {
            let dev_rule = signal_match(UPOWER_DEST, UPOWER_IFACE, member);
            if let Ok(sub) = self.bus.subscribe(dev_rule, SubOpts::default()) {
                guards.push(spawn_dbus_relay(
                    &self.exec,
                    "power-upower-devices",
                    Backend::Power,
                    DomainSet::POWER,
                    sub,
                    Arc::clone(&self.hub),
                    move |ev| {
                        if matches!(ev, IpcEvent::Signal(_)) {
                            return Some((
                                EventKey::global(Backend::Power, "peripherals"),
                                Event::Power(PowerEvent::PeripheralsChanged),
                            ));
                        }
                        None
                    },
                ));
            }
        }
    }
}
