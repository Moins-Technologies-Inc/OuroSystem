//! Services backend D-Bus signal watchers, `Subscribe`/`Unsubscribe` lifecycle, and
//! `daemon-reexec` (`NameOwnerChanged`) recovery (`CORE-012g` Slice 1).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ouro_ipc::{Bus, CallOpts, Event as IpcEvent, Match, Props, SubOpts};
use ouro_runtime::Exec;

use crate::dbus::{DbusRelayGuard, spawn_dbus_relay};
use crate::error::SystemError;
use crate::hub::{EventKey, Hub};
use crate::services::backend::ServicesBackend;
use crate::services::clients::{
    SYSTEMD_DEST, SYSTEMD_MANAGER_IFACE, SYSTEMD_MANAGER_PATH, SYSTEMD_UNIT_IFACE,
    SystemdManagerClient,
};
use crate::services::validate::{
    escape_unit_object_path, unescape_unit_object_path, validate_read_unit_name,
};
use crate::services::{ActiveState, Scope, ServicesEvent, UnitName, WatchGuard};
use crate::services_config::ServicesWatchMode;
use crate::{Backend, DomainSet, Event};

#[derive(Default)]
pub(crate) struct ScopeSubscribeState {
    pub(crate) refs: usize,
    pub(crate) owner_guard: Option<DbusRelayGuard>,
}

#[derive(Default)]
pub(crate) struct ServicesWatchers {
    pub(crate) domain_active: bool,
    pub(crate) domain_guards: Vec<DbusRelayGuard>,
    pub(crate) domain_subscribed_scopes: Vec<Scope>,
    pub(crate) system_sub: ScopeSubscribeState,
    pub(crate) user_sub: ScopeSubscribeState,
    pub(crate) unit_signals_total: AtomicU64,
}

/// RAII guard returned by [`ServicesBackend::activate_domain`] that deactivates services
/// domain watchers on drop.
pub struct ServicesDomainGuard {
    backend: Arc<ServicesBackend>,
}

impl std::fmt::Debug for ServicesDomainGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServicesDomainGuard")
            .finish_non_exhaustive()
    }
}

impl Drop for ServicesDomainGuard {
    fn drop(&mut self) {
        self.backend.deactivate_domains(DomainSet::SERVICES);
    }
}

pub(crate) fn job_removed_match() -> Match<'static> {
    Match::signal()
        .sender(SYSTEMD_DEST)
        .path(SYSTEMD_MANAGER_PATH)
        .interface(SYSTEMD_MANAGER_IFACE)
        .member("JobRemoved")
}

fn unit_props_changed_path_match(path: &str) -> Match<'_> {
    Match::signal()
        .sender(SYSTEMD_DEST)
        .path(path)
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .arg0(SYSTEMD_UNIT_IFACE)
}

fn unit_props_changed_namespace_match() -> Match<'static> {
    Match::signal()
        .sender(SYSTEMD_DEST)
        .path_namespace("/org/freedesktop/systemd1/unit")
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .arg0(SYSTEMD_UNIT_IFACE)
}

fn unit_inventory_match(member: &'static str) -> Match<'static> {
    Match::signal()
        .sender(SYSTEMD_DEST)
        .path(SYSTEMD_MANAGER_PATH)
        .interface(SYSTEMD_MANAGER_IFACE)
        .member(member)
}

fn map_unit_prop_event(scope: Scope, ev: IpcEvent) -> Option<(EventKey, Event)> {
    match ev {
        IpcEvent::Prop {
            path,
            iface,
            prop,
            value,
        } => {
            if iface.as_str() != SYSTEMD_UNIT_IFACE || prop.as_ref() != "ActiveState" {
                return None;
            }
            let active_str = value.as_ref()?.downcast_ref::<String>().ok()?;
            let unit_name = unescape_unit_object_path(path.as_str())?;
            let active = ActiveState::parse(&active_str);
            let key_obj = format!("{scope:?}:{unit_name}");
            Some((
                EventKey::new(Backend::Services, &key_obj, "ActiveState"),
                Event::Services(ServicesEvent::UnitChanged {
                    scope,
                    name: unit_name.into_boxed_str(),
                    active,
                }),
            ))
        }
        IpcEvent::Signal(msg) => {
            let path = msg.header().path()?.as_str().to_owned();
            let (iface, changed, _invalidated) = msg
                .body()
                .deserialize::<(String, Props, Vec<String>)>()
                .ok()?;
            if iface != SYSTEMD_UNIT_IFACE {
                return None;
            }
            let active_val = changed.get("ActiveState")?;
            let active_str = active_val.downcast_ref::<String>().ok()?;
            let unit_name = unescape_unit_object_path(&path)?;
            let active = ActiveState::parse(&active_str);
            let key_obj = format!("{scope:?}:{unit_name}");
            Some((
                EventKey::new(Backend::Services, &key_obj, "ActiveState"),
                Event::Services(ServicesEvent::UnitChanged {
                    scope,
                    name: unit_name.into_boxed_str(),
                    active,
                }),
            ))
        }
        _ => None,
    }
}

fn release_scope_sub_inner(watchers: &Mutex<ServicesWatchers>, bus: Bus, scope: Scope) {
    let (should_unsubscribe, dropped_owner_guard) = {
        let mut w = watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = match scope {
            Scope::System => &mut w.system_sub,
            Scope::User => &mut w.user_sub,
        };
        slot.refs = slot.refs.saturating_sub(1);
        if slot.refs == 0 {
            (true, slot.owner_guard.take())
        } else {
            (false, None)
        }
    };
    drop(dropped_owner_guard);
    if should_unsubscribe {
        let mgr = SystemdManagerClient::new(bus);
        if let Err(err) = mgr.unsubscribe(CallOpts::DEFAULT) {
            tracing::debug!(
                target: "ouro_system",
                scope = ?scope,
                error = %err,
                "best-effort systemd Manager.Unsubscribe() failed"
            );
        } else {
            tracing::debug!(
                target: "ouro_system",
                scope = ?scope,
                "systemd Manager.Unsubscribe() completed"
            );
        }
    }
}

fn install_owner_watcher_inner(
    exec: &Exec,
    hub: &Arc<Hub>,
    watchers: &Arc<Mutex<ServicesWatchers>>,
    scope: Scope,
    bus: Bus,
) {
    let Ok(sub) = bus.watch_name(SYSTEMD_DEST) else {
        return;
    };
    let watchers_c = Arc::clone(watchers);
    let hub_c = Arc::clone(hub);
    let exec_c = exec.clone();
    let bus_c = bus.clone();
    let guard = spawn_dbus_relay(
        exec,
        "svc-owner-watch",
        Backend::Services,
        DomainSet::SERVICES,
        sub,
        Arc::clone(hub),
        move |ev| {
            if let IpcEvent::NameOwner { owner, .. } = ev {
                if owner.is_some() {
                    let has_refs = {
                        let w = watchers_c
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        match scope {
                            Scope::System => w.system_sub.refs > 0,
                            Scope::User => w.user_sub.refs > 0,
                        }
                    };
                    if has_refs {
                        let b = bus_c.clone();
                        drop(exec_c.blocking("svc-resubscribe", move || {
                            let mgr = SystemdManagerClient::new(b);
                            if let Err(err) = mgr.subscribe(CallOpts::DEFAULT) {
                                tracing::debug!(
                                    target: "ouro_system",
                                    scope = ?scope,
                                    error = %err,
                                    "systemd re-Subscribe after owner change failed"
                                );
                            }
                        }));
                    }
                }
                hub_c.publish_resync(Backend::Services);
            }
            None
        },
    );
    let mut w = watchers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let slot = match scope {
        Scope::System => &mut w.system_sub,
        Scope::User => &mut w.user_sub,
    };
    slot.owner_guard = Some(guard);
}

impl ServicesBackend {
    /// Activate background services watchers and return an RAII guard that tears them down on drop.
    #[must_use]
    pub fn activate_domain(self: &Arc<Self>) -> ServicesDomainGuard {
        self.activate_domains(DomainSet::SERVICES);
        ServicesDomainGuard {
            backend: Arc::clone(self),
        }
    }

    pub(crate) fn acquire_scope_subscription(&self, scope: Scope) -> Result<(), SystemError> {
        let should_subscribe = {
            let mut w = self
                .watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = match scope {
                Scope::System => &mut w.system_sub,
                Scope::User => &mut w.user_sub,
            };
            let first = slot.refs == 0;
            slot.refs = slot.refs.saturating_add(1);
            first
        };

        if should_subscribe {
            let bus = self.bus_for(scope).clone();
            let mgr = SystemdManagerClient::new(bus.clone());
            if let Err(err) = mgr.subscribe(CallOpts::DEFAULT) {
                let mut w = self
                    .watchers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let slot = match scope {
                    Scope::System => &mut w.system_sub,
                    Scope::User => &mut w.user_sub,
                };
                slot.refs = slot.refs.saturating_sub(1);
                return Err(SystemError::from(err));
            }
            tracing::debug!(
                target: "ouro_system",
                scope = ?scope,
                "systemd Manager.Subscribe() active"
            );
            install_owner_watcher_inner(&self.exec, &self.hub, &self.watchers, scope, bus);
        }
        Ok(())
    }

    pub(crate) fn release_scope_subscription(&self, scope: Scope) {
        release_scope_sub_inner(&self.watchers, self.bus_for(scope).clone(), scope);
    }

    /// Install narrow per-unit `PropertiesChanged` match rules for `names` (`Services::watch`).
    pub(crate) fn watch_units(
        &self,
        scope: Scope,
        names: &[UnitName],
    ) -> Result<WatchGuard, SystemError> {
        for name in names {
            validate_read_unit_name(name.as_str())?;
        }
        if names.is_empty() {
            return Ok(WatchGuard::new(|| {}));
        }

        self.acquire_scope_subscription(scope)?;

        let bus = self.bus_for(scope).clone();
        let mut guards = Vec::with_capacity(names.len());
        for name in names {
            let path = escape_unit_object_path(name.as_str());
            let opts = SubOpts {
                queue_capacity: None,
                what: "services",
            };
            let sub = match bus.subscribe(unit_props_changed_path_match(&path), opts) {
                Ok(s) => s,
                Err(err) => {
                    drop(guards);
                    self.release_scope_subscription(scope);
                    return Err(SystemError::from(err));
                }
            };
            let watchers_c = Arc::clone(&self.watchers);
            guards.push(spawn_dbus_relay(
                &self.exec,
                "svc-unit-watch",
                Backend::Services,
                DomainSet::SERVICES,
                sub,
                Arc::clone(&self.hub),
                move |ev| {
                    let count = watchers_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .unit_signals_total
                        .fetch_add(1, Ordering::Relaxed)
                        + 1;
                    tracing::trace!(
                        target: "ouro_system",
                        scope = ?scope,
                        signals_total = count,
                        "services unit signal"
                    );
                    map_unit_prop_event(scope, ev)
                },
            ));
        }

        tracing::debug!(
            target: "ouro_system",
            scope = ?scope,
            count = names.len(),
            mode = "list",
            "installed per-unit systemd watch rules"
        );

        let watchers_drop = Arc::clone(&self.watchers);
        Ok(WatchGuard::new(move || {
            drop(guards);
            release_scope_sub_inner(&watchers_drop, bus, scope);
        }))
    }

    /// Start background watchers when `DomainSet::SERVICES` becomes active.
    pub fn activate_domains(&self, newly_active: DomainSet) {
        if !newly_active.contains(DomainSet::SERVICES) {
            return;
        }
        if *self.config.services().watch_mode() != ServicesWatchMode::All {
            return;
        }
        {
            let mut w = self
                .watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if w.domain_active {
                return;
            }
            w.domain_active = true;
        }

        let mut guards = Vec::new();
        let mut subscribed_scopes = Vec::new();
        for scope in [Scope::System, Scope::User] {
            if self.acquire_scope_subscription(scope).is_err() {
                continue;
            }
            subscribed_scopes.push(scope);
            let bus = self.bus_for(scope);
            let opts = SubOpts {
                queue_capacity: None,
                what: "services",
            };
            if let Ok(sub) = bus.subscribe(unit_props_changed_namespace_match(), opts) {
                guards.push(spawn_dbus_relay(
                    &self.exec,
                    "svc-all-props",
                    Backend::Services,
                    DomainSet::SERVICES,
                    sub,
                    Arc::clone(&self.hub),
                    move |ev| map_unit_prop_event(scope, ev),
                ));
            }
            for (member, task_name) in [
                ("UnitNew", "svc-unit-new"),
                ("UnitRemoved", "svc-unit-removed"),
            ] {
                if let Ok(sub) = bus.subscribe(unit_inventory_match(member), opts) {
                    let key_field = match scope {
                        Scope::System => "units_system",
                        Scope::User => "units_user",
                    };
                    guards.push(spawn_dbus_relay(
                        &self.exec,
                        task_name,
                        Backend::Services,
                        DomainSet::SERVICES,
                        sub,
                        Arc::clone(&self.hub),
                        move |ev| {
                            if matches!(ev, IpcEvent::Signal(_)) {
                                Some((
                                    EventKey::global(Backend::Services, key_field),
                                    Event::Services(ServicesEvent::UnitsChanged(scope)),
                                ))
                            } else {
                                None
                            }
                        },
                    ));
                }
            }
        }

        let mut w = self
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        w.domain_guards = guards;
        w.domain_subscribed_scopes = subscribed_scopes;
    }

    /// Tear down background watchers when `DomainSet::SERVICES` becomes inactive.
    pub fn deactivate_domains(&self, newly_inactive: DomainSet) {
        if !newly_inactive.contains(DomainSet::SERVICES) {
            return;
        }
        let (guards, scopes) = {
            let mut w = self
                .watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            w.domain_active = false;
            (
                std::mem::take(&mut w.domain_guards),
                std::mem::take(&mut w.domain_subscribed_scopes),
            )
        };
        drop(guards);
        for scope in scopes {
            self.release_scope_subscription(scope);
        }
    }
}
