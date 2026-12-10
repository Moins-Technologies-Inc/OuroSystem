//! Live in-memory Bluetooth adapter and device cache updated from BlueZ signals (`CORE-012b`).
//!
//! Stores parsed fields (never raw `OwnedVariant` maps) and maintains the live
//! `DeviceId -> (object_path, props)` index. Drops `RSSI`/`ManufacturerData`/`TxPower`-only
//! property bursts with zero allocation when no `DiscoveryGuard` is active.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use ouro_ipc::Props;

use crate::bluetooth::clients::{ADAPTER1_IFACE, BATTERY1_IFACE, DEVICE1_IFACE};
use crate::bluetooth::model::{
    FlapDetector, InterfaceMap, ManagedObjects, ParsedDevice, adapter_id_from_path, has_audio_uuid,
    is_unnamed_device, map_icon, parse_adapter_props, parse_device_props, parse_power_state,
    prop_bool, prop_i16, prop_str, prop_string_vec, prop_u8, rfkill_hard_blocked,
};
use crate::bluetooth::{Adapter, AdapterId, BluetoothEvent, BluetoothState, DeviceId, PowerState};
use crate::hub::EventKey;
use crate::text::{hash_identifier, sanitize_text};
use crate::{Backend, Event};

/// Property keys that represent inquiry/advertising churn and are dropped when no
/// `DiscoveryGuard` is active (`CORE-012b` §1).
const DISCOVERY_ONLY_KEYS: &[&str] = &["RSSI", "ManufacturerData", "TxPower"];

/// Return `true` if `changed` contains only discovery-churn keys (`RSSI`, `ManufacturerData`,
/// `TxPower`).
#[inline]
pub(crate) fn is_discovery_only_change(changed: &Props) -> bool {
    !changed.is_empty()
        && changed
            .keys()
            .all(|k| DISCOVERY_ONLY_KEYS.contains(&k.as_str()))
}

/// Live cache of BlueZ adapters, devices, `DeviceId -> path` index, and flap detector.
#[derive(Debug, Default)]
pub(crate) struct BluetoothCache {
    adapters: HashMap<String, Adapter>,
    devices_by_path: HashMap<String, ParsedDevice>,
    path_by_device: HashMap<DeviceId, String>,
    flap: FlapDetector,
    warned_unknown_power_state: bool,
    synced: bool,
}

impl BluetoothCache {
    pub(crate) fn is_synced(&self) -> bool {
        self.synced
    }

    pub(crate) fn invalidate(&mut self) {
        self.adapters.clear();
        self.devices_by_path.clear();
        self.path_by_device.clear();
        self.flap.clear();
        self.synced = false;
    }

    pub(crate) fn apply_managed_objects(
        &mut self,
        objects: &ManagedObjects,
        max_text_chars: usize,
        rfkill_root: &Path,
    ) {
        self.adapters.clear();
        self.devices_by_path.clear();
        self.path_by_device.clear();

        for (path, ifaces) in objects {
            let path_str = path.as_str();
            if let Some(ap) = ifaces.get(ADAPTER1_IFACE)
                && let Some((adapter, unknown)) =
                    parse_adapter_props(path_str, ap, Some(rfkill_root))
            {
                if unknown && !self.warned_unknown_power_state {
                    self.warned_unknown_power_state = true;
                    tracing::warn!(
                        target: "ouro_system",
                        adapter = adapter.id.as_str(),
                        "unknown BlueZ Adapter1.PowerState string; falling back to Powered"
                    );
                }
                self.adapters.insert(path_str.to_owned(), adapter);
            }
            if let Some(dp) = ifaces.get(DEVICE1_IFACE) {
                let bp = ifaces.get(BATTERY1_IFACE);
                if let Some(parsed) = parse_device_props(path_str, dp, bp, max_text_chars) {
                    let dev_id = parsed.device.id.clone();
                    self.devices_by_path.insert(path_str.to_owned(), parsed);
                    self.path_by_device.insert(dev_id, path_str.to_owned());
                }
            }
        }
        self.synced = true;
        tracing::debug!(
            target: "ouro_system",
            adapters = self.adapters.len(),
            count = self.devices_by_path.len(),
            "bluetooth path map synchronised"
        );
    }

    pub(crate) fn apply_interfaces_added(
        &mut self,
        path: &str,
        ifaces: &InterfaceMap,
        max_text_chars: usize,
        rfkill_root: &Path,
    ) -> Vec<(EventKey, Event)> {
        let mut out = Vec::new();
        if let Some(ap) = ifaces.get(ADAPTER1_IFACE)
            && let Some((adapter, unknown)) = parse_adapter_props(path, ap, Some(rfkill_root))
        {
            if unknown && !self.warned_unknown_power_state {
                self.warned_unknown_power_state = true;
                tracing::warn!(
                    target: "ouro_system",
                    adapter = adapter.id.as_str(),
                    "unknown BlueZ Adapter1.PowerState string; falling back to Powered"
                );
            }
            self.adapters.insert(path.to_owned(), adapter);
            out.push((
                EventKey::global(Backend::Bluetooth, "adapters"),
                Event::Bluetooth(BluetoothEvent::AdaptersChanged),
            ));
        }

        if let Some(dp) = ifaces.get(DEVICE1_IFACE) {
            let bp = ifaces.get(BATTERY1_IFACE);
            if let Some(parsed) = parse_device_props(path, dp, bp, max_text_chars) {
                let dev_id = parsed.device.id.clone();
                let existed = self.devices_by_path.contains_key(path);
                self.devices_by_path.insert(path.to_owned(), parsed);
                self.path_by_device.insert(dev_id.clone(), path.to_owned());
                if !existed {
                    out.push((
                        EventKey::new(Backend::Bluetooth, path, "DeviceAdded"),
                        Event::Bluetooth(BluetoothEvent::DeviceAdded(dev_id)),
                    ));
                }
            }
        } else if let Some(bp) = ifaces.get(BATTERY1_IFACE)
            && let Some(entry) = self.devices_by_path.get_mut(path)
            && let Some(pct) = prop_u8(bp, "Percentage")
        {
            entry.device.battery = Some(pct.min(100));
            out.push((
                EventKey::new(Backend::Bluetooth, path, "DeviceChanged"),
                Event::Bluetooth(device_changed_event(entry)),
            ));
        }
        out
    }

    pub(crate) fn apply_interfaces_removed(
        &mut self,
        path: &str,
        ifaces: &[String],
    ) -> Vec<(EventKey, Event)> {
        let mut out = Vec::new();

        if ifaces.iter().any(|i| i == ADAPTER1_IFACE) {
            self.adapters.remove(path);
            let victim_paths: Vec<String> = self
                .devices_by_path
                .iter()
                .filter(|(_, d)| d.adapter_path == path)
                .map(|(p, _)| p.clone())
                .collect();
            for dev_path in victim_paths {
                if let Some(removed) = self.devices_by_path.remove(&dev_path) {
                    self.path_by_device.remove(&removed.device.id);
                    self.flap.remove_device(&removed.device.id);
                    out.push((
                        EventKey::new(Backend::Bluetooth, &dev_path, "DeviceRemoved"),
                        Event::Bluetooth(BluetoothEvent::DeviceRemoved(removed.device.id)),
                    ));
                }
            }
            out.push((
                EventKey::global(Backend::Bluetooth, "adapters"),
                Event::Bluetooth(BluetoothEvent::AdaptersChanged),
            ));
        }

        if ifaces.iter().any(|i| i == DEVICE1_IFACE)
            && let Some(removed) = self.devices_by_path.remove(path)
        {
            self.path_by_device.remove(&removed.device.id);
            self.flap.remove_device(&removed.device.id);
            out.push((
                EventKey::new(Backend::Bluetooth, path, "DeviceRemoved"),
                Event::Bluetooth(BluetoothEvent::DeviceRemoved(removed.device.id)),
            ));
        } else if ifaces.iter().any(|i| i == BATTERY1_IFACE)
            && let Some(entry) = self.devices_by_path.get_mut(path)
        {
            entry.device.battery = None;
            out.push((
                EventKey::new(Backend::Bluetooth, path, "DeviceChanged"),
                Event::Bluetooth(device_changed_event(entry)),
            ));
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_properties_changed(
        &mut self,
        path: &str,
        iface: &str,
        changed: &Props,
        discovery_active: bool,
        max_text_chars: usize,
        threshold_per_min: u8,
        rfkill_root: &Path,
        now: Instant,
    ) -> Vec<(EventKey, Event)> {
        match iface {
            ADAPTER1_IFACE => {
                let Some(adapter) = self.adapters.get_mut(path) else {
                    return Vec::new();
                };
                if let Some(p) = prop_bool(changed, "Powered") {
                    adapter.powered = p;
                }
                if let Some(raw_ps) = prop_str(changed, "PowerState") {
                    let (mut ps, unknown) = parse_power_state(Some(raw_ps), adapter.powered);
                    if unknown && !self.warned_unknown_power_state {
                        self.warned_unknown_power_state = true;
                        tracing::warn!(
                            target: "ouro_system",
                            adapter = adapter.id.as_str(),
                            "unknown BlueZ Adapter1.PowerState string; falling back to Powered"
                        );
                    }
                    if ps == PowerState::Blocked
                        && adapter_id_from_path(path)
                            .is_some_and(|a| rfkill_hard_blocked(rfkill_root, a))
                    {
                        ps = PowerState::Blocked;
                    }
                    adapter.power_state = ps;
                }
                if let Some(d) = prop_bool(changed, "Discovering") {
                    adapter.discovering = d;
                }
                vec![(
                    EventKey::new(Backend::Bluetooth, path, "AdapterChanged"),
                    Event::Bluetooth(BluetoothEvent::AdapterChanged(adapter.id.clone())),
                )]
            }
            DEVICE1_IFACE => {
                // Zero-allocation drop of RSSI/ManufacturerData/TxPower churn when not discovering.
                if !discovery_active && is_discovery_only_change(changed) {
                    return Vec::new();
                }
                let Some(entry) = self.devices_by_path.get_mut(path) else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                let mut connected_toggled = false;
                if let Some(c) = prop_bool(changed, "Connected") {
                    if c != entry.device.connected {
                        connected_toggled = true;
                    }
                    entry.device.connected = c;
                }
                if let Some(p) = prop_bool(changed, "Paired") {
                    entry.device.paired = p;
                }
                if let Some(t) = prop_bool(changed, "Trusted") {
                    entry.device.trusted = t;
                }
                if let Some(sr) = prop_bool(changed, "ServicesResolved") {
                    entry.device.services_resolved = sr;
                }
                if let Some(icon) = prop_str(changed, "Icon") {
                    entry.device.icon = map_icon(Some(icon));
                }
                if let Some(uuids) = prop_string_vec(changed, "UUIDs") {
                    entry.device.audio = has_audio_uuid(&uuids);
                }
                let name_opt = prop_str(changed, "Name");
                if let Some(alias) = prop_str(changed, "Alias").or(name_opt) {
                    if !is_unnamed_device(name_opt, alias, &entry.address) {
                        entry.has_name = true;
                    }
                    entry.device.alias = sanitize_text(alias, max_text_chars);
                }
                if discovery_active && let Some(rssi) = prop_i16(changed, "RSSI") {
                    entry.device.rssi = Some(rssi);
                }

                let dev_id = entry.device.id.clone();
                out.push((
                    EventKey::new(Backend::Bluetooth, path, "DeviceChanged"),
                    Event::Bluetooth(device_changed_event(entry)),
                ));

                if connected_toggled && self.flap.record_transition(&dev_id, now, threshold_per_min)
                {
                    tracing::warn!(
                        target: "ouro_system",
                        dev_hash = hash_identifier(dev_id.as_str()),
                        "bluetooth device connection unstable (flapping)"
                    );
                    out.push((
                        EventKey::new(Backend::Bluetooth, path, "Unstable"),
                        Event::Bluetooth(BluetoothEvent::Unstable { device: dev_id }),
                    ));
                }
                out
            }
            BATTERY1_IFACE => {
                let Some(entry) = self.devices_by_path.get_mut(path) else {
                    return Vec::new();
                };
                if let Some(pct) = prop_u8(changed, "Percentage") {
                    entry.device.battery = Some(pct.min(100));
                    return vec![(
                        EventKey::new(Backend::Bluetooth, path, "DeviceChanged"),
                        Event::Bluetooth(device_changed_event(entry)),
                    )];
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Apply a single coalesced `PropertiesChanged` entry (`ouro_ipc::Event::Prop`).
    ///
    /// Returns immediately with zero allocation when `discovery_active == false` and
    /// `prop` is one of `RSSI`, `ManufacturerData`, or `TxPower`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_property_update(
        &mut self,
        path: &str,
        iface: &str,
        prop: &str,
        value: Option<&zbus::OwnedVariant>,
        discovery_active: bool,
        max_text_chars: usize,
        threshold_per_min: u8,
        rfkill_root: &Path,
        now: Instant,
    ) -> Vec<(EventKey, Event)> {
        if iface == DEVICE1_IFACE && !discovery_active && DISCOVERY_ONLY_KEYS.contains(&prop) {
            return Vec::new();
        }
        let Some(val) = value else {
            if iface == BATTERY1_IFACE
                && prop == "Percentage"
                && let Some(entry) = self.devices_by_path.get_mut(path)
            {
                entry.device.battery = None;
                return vec![(
                    EventKey::new(Backend::Bluetooth, path, "DeviceChanged"),
                    Event::Bluetooth(device_changed_event(entry)),
                )];
            }
            return Vec::new();
        };
        let mut changed = Props::with_capacity(1);
        changed.insert(prop.to_owned(), val.clone());
        self.apply_properties_changed(
            path,
            iface,
            &changed,
            discovery_active,
            max_text_chars,
            threshold_per_min,
            rfkill_root,
            now,
        )
    }

    pub(crate) fn snapshot(&self, show_unnamed: bool) -> BluetoothState {
        let mut adapters: Vec<Adapter> = self.adapters.values().cloned().collect();
        let mut devices: Vec<crate::bluetooth::BtDevice> = self
            .devices_by_path
            .values()
            .filter(|d| show_unnamed || d.has_name)
            .map(|d| d.device.clone())
            .collect();
        adapters.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        devices.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        BluetoothState { adapters, devices }
    }

    pub(crate) fn device_paths(&self, id: &DeviceId) -> Option<(String, String)> {
        let dev_path = self.path_by_device.get(id)?;
        let entry = self.devices_by_path.get(dev_path)?;
        Some((dev_path.clone(), entry.adapter_path.clone()))
    }

    pub(crate) fn adapter_paths(&self, filter: Option<&AdapterId>) -> Vec<(AdapterId, String)> {
        let mut list: Vec<(AdapterId, String)> = self
            .adapters
            .iter()
            .filter(|(_, a)| filter.is_none_or(|f| f == &a.id))
            .map(|(p, a)| (a.id.clone(), p.clone()))
            .collect();
        list.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        list
    }
}

fn device_changed_event(entry: &ParsedDevice) -> BluetoothEvent {
    BluetoothEvent::DeviceChanged {
        id: entry.device.id.clone(),
        connected: entry.device.connected,
        paired: entry.device.paired,
        battery: entry.device.battery,
        rssi: entry.device.rssi,
    }
}
