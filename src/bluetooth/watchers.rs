//! Bluetooth backend background D-Bus signal watchers (`CORE-012b` Slice 1).
//!
//! Registers the exact 4 BlueZ signal match rules (`ObjectManager`, `Adapter1`, `Device1`,
//! `Battery1` `PropertiesChanged`) plus `watch_name("org.bluez")` when `DomainSet::BLUETOOTH`
//! becomes active, and tears all of them down when the last subscriber drops.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use ouro_ipc::{Event as IpcEvent, Match, Props, SubOpts};
use zbus::OwnedObjectPath;

use crate::bluetooth::backend::BluetoothBackend;
use crate::bluetooth::clients::{
    ADAPTER1_IFACE, BATTERY1_IFACE, BLUEZ_DEST, BLUEZ_OM_PATH, DEVICE1_IFACE, OBJECT_MANAGER_IFACE,
};
use crate::bluetooth::model::InterfaceMap;
use crate::dbus::{DbusRelayGuard, spawn_dbus_relay};
use crate::error::AbsentReason;
use crate::text::hash_identifier;
use crate::{Backend, CapState, DomainSet};

/// The 4 exact BlueZ D-Bus signal match rules specified by `CORE-012b` §1:
///
/// 1. `sender=org.bluez,path=/,interface=org.freedesktop.DBus.ObjectManager`
/// 2. `sender=org.bluez,path_namespace=/org/bluez,interface=org.freedesktop.DBus.Properties,member=PropertiesChanged,arg0=org.bluez.Adapter1`
/// 3. `sender=org.bluez,path_namespace=/org/bluez,interface=org.freedesktop.DBus.Properties,member=PropertiesChanged,arg0=org.bluez.Device1`
/// 4. `sender=org.bluez,path_namespace=/org/bluez,interface=org.freedesktop.DBus.Properties,member=PropertiesChanged,arg0=org.bluez.Battery1`
///
/// ```
/// use ouro_system::bluetooth::BLUEZ_MATCH_RULES;
///
/// assert_eq!(BLUEZ_MATCH_RULES.len(), 4);
/// assert_eq!(BLUEZ_MATCH_RULES[0].sender, Some("org.bluez"));
/// ```
pub const BLUEZ_MATCH_RULES: [Match<'static>; 4] = [
    Match::signal()
        .sender(BLUEZ_DEST)
        .path(BLUEZ_OM_PATH)
        .interface(OBJECT_MANAGER_IFACE),
    Match::signal()
        .sender(BLUEZ_DEST)
        .path_namespace("/org/bluez")
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .arg0(ADAPTER1_IFACE),
    Match::signal()
        .sender(BLUEZ_DEST)
        .path_namespace("/org/bluez")
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .arg0(DEVICE1_IFACE),
    Match::signal()
        .sender(BLUEZ_DEST)
        .path_namespace("/org/bluez")
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .arg0(BATTERY1_IFACE),
];

#[derive(Default)]
pub(crate) struct BluetoothWatchers {
    active: bool,
    guards: Vec<DbusRelayGuard>,
}

/// RAII guard returned by [`BluetoothBackend::activate_domain`] that deactivates Bluetooth
/// watchers on drop.
pub struct BluetoothDomainGuard {
    backend: Arc<BluetoothBackend>,
}

impl std::fmt::Debug for BluetoothDomainGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BluetoothDomainGuard")
            .finish_non_exhaustive()
    }
}

impl Drop for BluetoothDomainGuard {
    fn drop(&mut self) {
        self.backend.deactivate_domains(DomainSet::BLUETOOTH);
    }
}

impl BluetoothBackend {
    /// Activate background BlueZ watchers and return an RAII guard that tears them down on drop.
    #[must_use]
    pub fn activate_domain(self: &Arc<Self>) -> BluetoothDomainGuard {
        self.activate_domains(DomainSet::BLUETOOTH);
        BluetoothDomainGuard {
            backend: Arc::clone(self),
        }
    }

    /// Start background BlueZ D-Bus watchers when `DomainSet::BLUETOOTH` becomes active.
    pub fn activate_domains(self: &Arc<Self>, newly_active: DomainSet) {
        if !newly_active.contains(DomainSet::BLUETOOTH) {
            return;
        }
        let mut w = self
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if w.active {
            return;
        }
        w.active = true;
        self.watchers_active.store(true, Ordering::Release);
        self.spawn_bluez_watchers(&mut w.guards);
    }

    /// Tear down background BlueZ D-Bus watchers when `DomainSet::BLUETOOTH` becomes inactive.
    pub fn deactivate_domains(&self, newly_inactive: DomainSet) {
        if !newly_inactive.contains(DomainSet::BLUETOOTH) {
            return;
        }
        let mut w = self
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        w.active = false;
        self.watchers_active.store(false, Ordering::Release);
        w.guards.clear();
    }

    fn spawn_bluez_watchers(self: &Arc<Self>, guards: &mut Vec<DbusRelayGuard>) {
        // Watch org.bluez NameOwnerChanged for daemon restart / appear / disappear.
        if let Ok(sub) = self.bus.watch_name(BLUEZ_DEST) {
            let backend = Arc::clone(self);
            let hub = Arc::clone(&self.hub);
            let exec_c = self.exec.clone();
            guards.push(spawn_dbus_relay(
                &self.exec,
                "bt-name-watch",
                Backend::Bluetooth,
                DomainSet::BLUETOOTH,
                sub,
                hub,
                move |ev| {
                    if let IpcEvent::NameOwner { owner, .. } = ev {
                        {
                            let mut cache = backend
                                .cache
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            cache.invalidate();
                        }
                        if owner.is_some() {
                            backend
                                .caps
                                .set_state(Backend::Bluetooth, CapState::Available);
                            let b = Arc::clone(&backend);
                            drop(exec_c.blocking("bt-resync", move || {
                                if let Err(err) = b.resync() {
                                    tracing::debug!(
                                        target: "ouro_system",
                                        error = %err,
                                        "bluetooth resync after owner change failed"
                                    );
                                }
                            }));
                            backend.hub.publish_resync(Backend::Bluetooth);
                        } else {
                            backend.caps.set_state(
                                Backend::Bluetooth,
                                CapState::Absent(AbsentReason::NotRunning),
                            );
                            backend.hub.publish_resync(Backend::Bluetooth);
                        }
                    }
                    None
                },
            ));
        }

        // Rule 1: ObjectManager (InterfacesAdded / InterfacesRemoved) at /
        let om_opts = SubOpts {
            queue_capacity: None,
            what: "bluetooth",
        };
        if let Ok(sub) = self.bus.subscribe(BLUEZ_MATCH_RULES[0], om_opts) {
            let backend = Arc::clone(self);
            let hub_pub = Arc::clone(&self.hub);
            guards.push(spawn_dbus_relay(
                &self.exec,
                "bt-object-manager",
                Backend::Bluetooth,
                DomainSet::BLUETOOTH,
                sub,
                Arc::clone(&self.hub),
                move |ev| {
                    let IpcEvent::Signal(msg) = ev else {
                        return None;
                    };
                    let member = msg.header().member()?.as_str().to_owned();
                    let events = match member.as_str() {
                        "InterfacesAdded" => {
                            let (obj_path, ifaces) = msg
                                .body()
                                .deserialize::<(OwnedObjectPath, InterfaceMap)>()
                                .ok()?;
                            tracing::trace!(
                                target: "ouro_system",
                                member = "InterfacesAdded",
                                path_hash = hash_identifier(obj_path.as_str()),
                                "bluetooth signal"
                            );
                            let mut cache = backend
                                .cache
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            cache.apply_interfaces_added(
                                obj_path.as_str(),
                                &ifaces,
                                backend.max_text_chars(),
                                &backend.rfkill_root,
                            )
                        }
                        "InterfacesRemoved" => {
                            let (obj_path, ifaces) = msg
                                .body()
                                .deserialize::<(OwnedObjectPath, Vec<String>)>()
                                .ok()?;
                            tracing::trace!(
                                target: "ouro_system",
                                member = "InterfacesRemoved",
                                path_hash = hash_identifier(obj_path.as_str()),
                                "bluetooth signal"
                            );
                            let mut cache = backend
                                .cache
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            cache.apply_interfaces_removed(obj_path.as_str(), &ifaces)
                        }
                        _ => return None,
                    };
                    for (key, event) in events {
                        hub_pub.publish(DomainSet::BLUETOOTH, key, event);
                    }
                    None
                },
            ));
        }

        // Rules 2, 3, 4: PropertiesChanged for Adapter1, Device1, Battery1
        for (rule, task_name) in [
            (BLUEZ_MATCH_RULES[1], "bt-adapter-props"),
            (BLUEZ_MATCH_RULES[2], "bt-device-props"),
            (BLUEZ_MATCH_RULES[3], "bt-battery-props"),
        ] {
            let opts = SubOpts {
                queue_capacity: None,
                what: "bluetooth",
            };
            if let Ok(sub) = self.bus.subscribe(rule, opts) {
                let backend = Arc::clone(self);
                let hub_pub = Arc::clone(&self.hub);
                guards.push(spawn_dbus_relay(
                    &self.exec,
                    task_name,
                    Backend::Bluetooth,
                    DomainSet::BLUETOOTH,
                    sub,
                    Arc::clone(&self.hub),
                    move |ev| {
                        let discovery_active = backend.discovery_guards.load(Ordering::Acquire) > 0;
                        let threshold = *backend.config.bluetooth().unstable_threshold_per_min();
                        let events = match ev {
                            IpcEvent::Prop {
                                path,
                                iface,
                                prop,
                                value,
                            } => {
                                // Fast zero-alloc drop of discovery churn when no guard is held.
                                if !discovery_active
                                    && iface.as_str() == DEVICE1_IFACE
                                    && matches!(
                                        prop.as_ref(),
                                        "RSSI" | "ManufacturerData" | "TxPower"
                                    )
                                {
                                    return None;
                                }
                                tracing::trace!(
                                    target: "ouro_system",
                                    member = "PropertiesChanged",
                                    path_hash = hash_identifier(path.as_str()),
                                    "bluetooth signal"
                                );
                                let mut cache = backend
                                    .cache
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                cache.apply_property_update(
                                    path.as_str(),
                                    iface.as_str(),
                                    prop.as_ref(),
                                    value.as_ref(),
                                    discovery_active,
                                    backend.max_text_chars(),
                                    threshold,
                                    &backend.rfkill_root,
                                    Instant::now(),
                                )
                            }
                            IpcEvent::Signal(msg) => {
                                let path = msg.header().path()?.as_str().to_owned();
                                let (iface, changed, _invalidated) = msg
                                    .body()
                                    .deserialize::<(String, Props, Vec<String>)>()
                                    .ok()?;
                                tracing::trace!(
                                    target: "ouro_system",
                                    member = "PropertiesChanged",
                                    path_hash = hash_identifier(&path),
                                    "bluetooth signal"
                                );
                                let mut cache = backend
                                    .cache
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                cache.apply_properties_changed(
                                    &path,
                                    &iface,
                                    &changed,
                                    discovery_active,
                                    backend.max_text_chars(),
                                    threshold,
                                    &backend.rfkill_root,
                                    Instant::now(),
                                )
                            }
                            _ => return None,
                        };
                        for (key, event) in events {
                            hub_pub.publish(DomainSet::BLUETOOTH, key, event);
                        }
                        None
                    },
                ));
            }
        }
    }
}
