//! Concrete BlueZ D-Bus [`Bluetooth`] backend implementation (`CORE-012b` Slice 1).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ouro_ipc::{Bus, CallOpts, CallTimeout, Props};
use ouro_runtime::Exec;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::bluetooth::clients::{
    BluezAdapter1Client, BluezDevice1Client, BluezObjectManagerClient, BluezOp,
    map_bluez_ipc_error, map_bluez_ipc_error_always,
};
use crate::bluetooth::model::{DEFAULT_RFKILL_SYSFS_ROOT, parse_device_id, rfkill_hard_blocked};
use crate::bluetooth::state::BluetoothCache;
use crate::bluetooth::watchers::BluetoothWatchers;
use crate::bluetooth::{
    AdapterId, Bluetooth, BluetoothEvent, BluetoothState, DeviceId, DiscoveryFilter,
    DiscoveryGuard, ProfileUuid, Transport,
};
#[cfg(feature = "bluetooth-agent")]
use crate::bluetooth::{PairingReply, PairingRequestId};
use crate::caps::CapabilityTracker;
use crate::config::SystemConfig;
use crate::error::{AbsentReason, DeniedReason, SystemError};
use crate::hub::{EventKey, Hub};
use crate::text::hash_identifier;
use crate::{Backend, CapState, DomainSet, Event};

/// Synchronous, event-driven BlueZ D-Bus backend implementing [`Bluetooth`] (`CORE-012b` Slice 1).
pub struct BluetoothBackend {
    pub(crate) exec: Exec,
    pub(crate) bus: Bus,
    pub(crate) hub: Arc<Hub>,
    pub(crate) caps: Arc<CapabilityTracker>,
    pub(crate) config: SystemConfig,
    pub(crate) rfkill_root: PathBuf,
    pub(crate) cache: Arc<Mutex<BluetoothCache>>,
    pub(crate) discovery_guards: Arc<AtomicUsize>,
    pub(crate) watchers_active: Arc<AtomicBool>,
    pub(crate) watchers: Mutex<BluetoothWatchers>,
}

impl std::fmt::Debug for BluetoothBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BluetoothBackend").finish_non_exhaustive()
    }
}

impl BluetoothBackend {
    /// Construct a lazy [`BluetoothBackend`] backed by the shared system [`Bus`].
    ///
    /// Performs zero I/O; BlueZ is probed on first method call or domain subscription.
    #[must_use]
    pub fn new(
        exec: Exec,
        bus: Bus,
        hub: Arc<Hub>,
        caps: Arc<CapabilityTracker>,
        config: SystemConfig,
    ) -> Self {
        Self::new_with_rfkill_root(
            exec,
            bus,
            hub,
            caps,
            config,
            PathBuf::from(DEFAULT_RFKILL_SYSFS_ROOT),
        )
    }

    /// Construct a [`BluetoothBackend`] with a custom read-only sysfs rfkill root (for testing).
    #[must_use]
    pub fn new_with_rfkill_root(
        exec: Exec,
        bus: Bus,
        hub: Arc<Hub>,
        caps: Arc<CapabilityTracker>,
        config: SystemConfig,
        rfkill_root: PathBuf,
    ) -> Self {
        Self {
            exec,
            bus,
            hub,
            caps,
            config,
            rfkill_root,
            cache: Arc::new(Mutex::new(BluetoothCache::default())),
            discovery_guards: Arc::new(AtomicUsize::new(0)),
            watchers_active: Arc::new(AtomicBool::new(false)),
            watchers: Mutex::new(BluetoothWatchers::default()),
        }
    }

    pub(crate) fn max_text_chars(&self) -> usize {
        usize::from(*self.config.limits().max_text_chars())
    }

    fn retries(&self) -> u8 {
        *self.config.retry().reads()
    }

    fn connect_call_opts(&self) -> CallOpts {
        CallOpts {
            timeout: CallTimeout::Ms(*self.config.bluetooth().connect_timeout_ms()),
            interactive_auth: false,
        }
    }

    /// Perform a single `GetManagedObjects` (idempotent read; retried `system.retry.reads` times
    /// on `Timeout` per Q3/E15) and populate the live cache.
    pub(crate) fn resync(&self) -> Result<(), SystemError> {
        let client = BluezObjectManagerClient::new(self.bus.clone());
        let attempts = usize::from(self.retries()).saturating_add(1);
        let mut last_err = None;
        for attempt in 0..attempts {
            match client.get_managed_objects(CallOpts::DEFAULT) {
                Ok(objects) => {
                    let mut cache = self
                        .cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    cache.apply_managed_objects(&objects, self.max_text_chars(), &self.rfkill_root);
                    self.caps.set_state(Backend::Bluetooth, CapState::Available);
                    return Ok(());
                }
                Err(ipc_err) => {
                    let err = SystemError::from(ipc_err);
                    match &err {
                        SystemError::Absent { reason, .. } => {
                            self.caps
                                .set_state(Backend::Bluetooth, CapState::Absent(*reason));
                            return Err(err);
                        }
                        SystemError::Denied { .. } => {
                            self.caps.set_state(Backend::Bluetooth, CapState::Denied);
                            return Err(err);
                        }
                        SystemError::Timeout { .. } if attempt + 1 < attempts => {
                            last_err = Some(err);
                            continue;
                        }
                        _ => return Err(err),
                    }
                }
            }
        }
        Err(last_err.unwrap_or(SystemError::Timeout { op: "bluetooth" }))
    }

    fn ensure_synced(&self) -> Result<(), SystemError> {
        let is_synced = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_synced();
        if !is_synced {
            self.resync()?;
        }
        Ok(())
    }

    fn resolve_device(&self, dev: &DeviceId) -> Result<(String, String), SystemError> {
        if parse_device_id(dev).is_none() {
            return Err(SystemError::Invalid {
                what: "bluetooth",
                field: "device",
            });
        }
        self.ensure_synced()?;
        let found = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .device_paths(dev);
        found.ok_or(SystemError::Gone { what: "bluetooth" })
    }

    fn resolve_adapters(
        &self,
        adapter: Option<&AdapterId>,
    ) -> Result<Vec<(AdapterId, String)>, SystemError> {
        self.ensure_synced()?;
        let list = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .adapter_paths(adapter);
        if list.is_empty() {
            return Err(if adapter.is_some() {
                SystemError::Gone { what: "bluetooth" }
            } else {
                SystemError::Absent {
                    what: "bluetooth",
                    reason: AbsentReason::NoDevice,
                }
            });
        }
        Ok(list)
    }
}

impl Bluetooth for BluetoothBackend {
    fn snapshot(&self) -> Result<BluetoothState, SystemError> {
        let _span = ouro_runtime::perf_span!("bluetooth.snapshot").entered();
        let can_use_cache = self.watchers_active.load(Ordering::Acquire)
            && self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_synced();
        if !can_use_cache {
            self.resync()?;
        }
        let show_unnamed = *self.config.bluetooth().show_unnamed();
        let cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(cache.snapshot(show_unnamed))
    }

    fn set_powered(&self, adapter: Option<&AdapterId>, on: bool) -> Result<(), SystemError> {
        let targets = self.resolve_adapters(adapter)?;
        let client = BluezAdapter1Client::new(self.bus.clone());
        let mut first_err = None;
        for (id, path) in targets {
            let started = Instant::now();
            match client.set_powered_at(&path, on, CallOpts::DEFAULT) {
                Ok(()) => {
                    tracing::info!(
                        target: "ouro_system",
                        action = "set_powered",
                        adapter = id.as_str(),
                        on,
                        outcome = "ok",
                        duration_ms = started.elapsed().as_millis() as u64,
                        "bluetooth adapter power updated"
                    );
                }
                Err(ipc_err) => {
                    let mapped = map_bluez_ipc_error_always("bluetooth.power", ipc_err);
                    if matches!(
                        mapped,
                        SystemError::Denied {
                            reason: DeniedReason::Blocked,
                            ..
                        }
                    ) {
                        let hard = rfkill_hard_blocked(&self.rfkill_root, id.as_str());
                        tracing::warn!(
                            target: "ouro_system",
                            adapter = id.as_str(),
                            hard_blocked = hard,
                            "bluetooth adapter blocked by rfkill (never writing the kernel rfkill device)"
                        );
                    }
                    if first_err.is_none() {
                        first_err = Some(mapped);
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn start_discovery(
        &self,
        adapter: Option<&AdapterId>,
        filter: &DiscoveryFilter,
    ) -> Result<DiscoveryGuard, SystemError> {
        let targets = self.resolve_adapters(adapter)?;
        let Some((adapter_id, path)) = targets.into_iter().next() else {
            return Err(SystemError::Absent {
                what: "bluetooth",
                reason: AbsentReason::NoDevice,
            });
        };

        let transport_str = match filter.transport {
            Transport::Auto => "auto",
            Transport::BrEdr => "bredr",
            Transport::Le => "le",
        };
        let mut filter_map: Props = HashMap::new();
        if let Ok(v) = OwnedVariant::try_from(Variant::from(transport_str.to_owned())) {
            filter_map.insert("Transport".to_owned(), v);
        }
        if let Some(min_rssi) = filter.min_rssi
            && let Ok(v) = OwnedVariant::try_from(Variant::from(min_rssi))
        {
            filter_map.insert("RSSI".to_owned(), v);
        }

        let client = BluezAdapter1Client::new(self.bus.clone());
        if let Err(err) = client.set_discovery_filter_at(&path, &filter_map, CallOpts::DEFAULT) {
            map_bluez_ipc_error(BluezOp::Generic, "bluetooth.discovery", err)?;
        }

        if let Err(ipc_err) = client.start_discovery_at(&path, CallOpts::DEFAULT) {
            let err = map_bluez_ipc_error_always("bluetooth.discovery", ipc_err);
            if matches!(
                err,
                SystemError::Timeout { .. } | SystemError::Malformed { .. }
            ) && let Err(stop_err) = client.stop_discovery_at(&path, CallOpts::DEFAULT)
            {
                tracing::debug!(
                    target: "ouro_system",
                    adapter = adapter_id.as_str(),
                    error = %stop_err,
                    "best-effort StopDiscovery after failed StartDiscovery did not succeed"
                );
            }
            return Err(err);
        }

        self.discovery_guards.fetch_add(1, Ordering::AcqRel);
        tracing::debug!(
            target: "ouro_system",
            adapter = adapter_id.as_str(),
            transport = transport_str,
            unique_name = self.bus.unique_name().as_deref().unwrap_or(""),
            "bluetooth discovery started"
        );

        let guards_count = Arc::clone(&self.discovery_guards);
        let stop_client = client;
        let stop_path = path;
        let stop_adapter = adapter_id;
        Ok(DiscoveryGuard::new(move || {
            let prev = guards_count.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                match stop_client.stop_discovery_at(&stop_path, CallOpts::DEFAULT) {
                    Ok(()) => {
                        tracing::debug!(
                            target: "ouro_system",
                            adapter = stop_adapter.as_str(),
                            "bluetooth discovery stopped"
                        );
                    }
                    Err(stop_err) => {
                        tracing::debug!(
                            target: "ouro_system",
                            adapter = stop_adapter.as_str(),
                            error = %stop_err,
                            "best-effort StopDiscovery on guard drop did not succeed"
                        );
                    }
                }
            }
        }))
    }

    fn connect(&self, dev: &DeviceId, profile: Option<ProfileUuid>) -> Result<(), SystemError> {
        let profile_label = profile.as_ref().map(|p| p.as_uuid_str()).unwrap_or("all");
        let _span =
            ouro_runtime::perf_span!("bluetooth.connect", profile = profile_label).entered();
        let (dev_path, _) = self.resolve_device(dev)?;
        let client = BluezDevice1Client::new(self.bus.clone());
        let opts = self.connect_call_opts();
        let started = Instant::now();

        let res = match &profile {
            Some(uuid) => client.connect_profile_at(&dev_path, uuid.as_uuid_str(), opts),
            None => client.connect_at(&dev_path, opts),
        };
        let mapped = match res {
            Ok(()) => Ok(()),
            Err(err) => map_bluez_ipc_error(BluezOp::Connect, "bluetooth.connect", err),
        };
        tracing::info!(
            target: "ouro_system",
            action = "connect",
            dev_hash = hash_identifier(dev.as_str()),
            profile = profile_label,
            outcome = if mapped.is_ok() { "ok" } else { "err" },
            duration_ms = started.elapsed().as_millis() as u64,
            "bluetooth connect finished"
        );
        mapped
    }

    fn disconnect(&self, dev: &DeviceId) -> Result<(), SystemError> {
        let (dev_path, _) = self.resolve_device(dev)?;
        let client = BluezDevice1Client::new(self.bus.clone());
        let started = Instant::now();
        let mapped = match client.disconnect_at(&dev_path, CallOpts::DEFAULT) {
            Ok(()) => Ok(()),
            Err(err) => map_bluez_ipc_error(BluezOp::Disconnect, "bluetooth.disconnect", err),
        };
        tracing::info!(
            target: "ouro_system",
            action = "disconnect",
            dev_hash = hash_identifier(dev.as_str()),
            outcome = if mapped.is_ok() { "ok" } else { "err" },
            duration_ms = started.elapsed().as_millis() as u64,
            "bluetooth disconnect finished"
        );
        mapped
    }

    fn pair(&self, dev: &DeviceId) -> Result<(), SystemError> {
        let _span = ouro_runtime::perf_span!("bluetooth.pair").entered();
        let (dev_path, _) = self.resolve_device(dev)?;
        let client = BluezDevice1Client::new(self.bus.clone());
        let opts = self.connect_call_opts();
        let started = Instant::now();

        let mapped = match client.pair_at(&dev_path, opts) {
            Ok(()) => Ok(()),
            Err(err) => map_bluez_ipc_error(BluezOp::Pair, "bluetooth.pair", err),
        };

        let ok = mapped.is_ok();
        if ok
            && *self.config.bluetooth().trust_after_pair()
            && let Err(trust_err) = client.set_trusted_at(&dev_path, true, CallOpts::DEFAULT)
        {
            tracing::warn!(
                target: "ouro_system",
                dev_hash = hash_identifier(dev.as_str()),
                error = %trust_err,
                "post-pair set_trusted failed"
            );
        }

        self.hub.publish(
            DomainSet::BLUETOOTH,
            EventKey::new(Backend::Bluetooth, &dev_path, "PairingFinished"),
            Event::Bluetooth(BluetoothEvent::PairingFinished {
                device: dev.clone(),
                ok,
            }),
        );
        tracing::info!(
            target: "ouro_system",
            action = "pair",
            dev_hash = hash_identifier(dev.as_str()),
            outcome = if ok { "ok" } else { "err" },
            duration_ms = started.elapsed().as_millis() as u64,
            "bluetooth pair finished"
        );
        mapped
    }

    fn cancel_pairing(&self, dev: &DeviceId) -> Result<(), SystemError> {
        let (dev_path, _) = self.resolve_device(dev)?;
        let client = BluezDevice1Client::new(self.bus.clone());
        match client.cancel_pairing_at(&dev_path, CallOpts::DEFAULT) {
            Ok(()) => Ok(()),
            Err(err) => {
                map_bluez_ipc_error(BluezOp::CancelPairing, "bluetooth.cancel_pairing", err)
            }
        }
    }

    fn set_trusted(&self, dev: &DeviceId, on: bool) -> Result<(), SystemError> {
        let (dev_path, _) = self.resolve_device(dev)?;
        let client = BluezDevice1Client::new(self.bus.clone());
        match client.set_trusted_at(&dev_path, on, CallOpts::DEFAULT) {
            Ok(()) => Ok(()),
            Err(err) => map_bluez_ipc_error(BluezOp::Generic, "bluetooth.set_trusted", err),
        }
    }

    fn forget(&self, dev: &DeviceId) -> Result<(), SystemError> {
        let (dev_path, adapter_path) = self.resolve_device(dev)?;
        let obj_path = OwnedObjectPath::try_from(dev_path.as_str()).map_err(|err| {
            tracing::debug!(
                target: "ouro_system",
                error = %err,
                "invalid cached BlueZ device object path"
            );
            SystemError::Invalid {
                what: "bluetooth",
                field: "path",
            }
        })?;
        let client = BluezAdapter1Client::new(self.bus.clone());
        let started = Instant::now();
        let mapped = match client.remove_device_at(&adapter_path, &obj_path, CallOpts::DEFAULT) {
            Ok(()) => Ok(()),
            Err(err) => map_bluez_ipc_error(BluezOp::Generic, "bluetooth.forget", err),
        };
        tracing::info!(
            target: "ouro_system",
            action = "forget",
            dev_hash = hash_identifier(dev.as_str()),
            outcome = if mapped.is_ok() { "ok" } else { "err" },
            duration_ms = started.elapsed().as_millis() as u64,
            "bluetooth forget finished"
        );
        mapped
    }

    #[cfg(feature = "bluetooth-agent")]
    fn respond_pairing(
        &self,
        _req: PairingRequestId,
        _reply: PairingReply,
    ) -> Result<(), SystemError> {
        Err(SystemError::Unsupported { what: "bluetooth" })
    }
}
