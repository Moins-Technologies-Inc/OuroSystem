//! Bluetooth backend base traits, plain data types, and BlueZ D-Bus backend (`CORE-012b` Slice 1).

pub mod backend;
pub mod clients;
pub mod model;
mod state;
pub mod watchers;

pub use backend::BluetoothBackend;
pub use clients::{
    ADAPTER1_IFACE, BATTERY1_IFACE, BLUEZ_DEST, BLUEZ_OM_PATH, BluezAdapter1Client,
    BluezBattery1Client, BluezDevice1Client, BluezObjectManagerClient, DEVICE1_IFACE,
    OBJECT_MANAGER_IFACE, map_bluez_error_token,
};
pub use model::{
    DEFAULT_RFKILL_SYSFS_ROOT, FlapDetector, InterfaceMap, ManagedObjects, has_audio_uuid,
    is_audio_uuid, map_icon, parse_device_id, parse_managed_objects_seed, parse_power_state,
    project, rfkill_hard_blocked, valid_address,
};
pub use watchers::{BLUEZ_MATCH_RULES, BluetoothDomainGuard};

use crate::SystemError;

/// Opaque BlueZ adapter identifier (for example `hci0`).
///
/// ```
/// use ouro_system::bluetooth::AdapterId;
///
/// let id = AdapterId::new("hci0");
/// assert_eq!(id.as_str(), "hci0");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AdapterId(Box<str>);

impl AdapterId {
    /// Construct an adapter identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the adapter identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Validated Bluetooth device identifier (adapter + MAC address).
///
/// ```
/// use ouro_system::bluetooth::DeviceId;
///
/// let id = DeviceId::new("hci0/AA:BB:CC:DD:EE:FF");
/// assert!(!id.as_str().is_empty());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceId(Box<str>);

impl DeviceId {
    /// Construct a device identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the device identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Validated 36-character Bluetooth UUID string.
///
/// ```
/// use ouro_system::bluetooth::Uuid128;
///
/// let uuid = Uuid128::new("0000110b-0000-1000-8000-00805f9b34fb");
/// assert_eq!(uuid.as_str().len(), 36);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Uuid128(Box<str>);

impl Uuid128 {
    /// Construct a 128-bit UUID wrapper.
    #[must_use]
    pub fn new(uuid: impl Into<Box<str>>) -> Self {
        Self(uuid.into())
    }

    /// Borrow the UUID string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifier for an active inbound BlueZ pairing request.
///
/// ```
/// use ouro_system::bluetooth::PairingRequestId;
///
/// assert_ne!(PairingRequestId(1), PairingRequestId(2));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PairingRequestId(pub u64);

/// BlueZ adapter power state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerState {
    /// Adapter powered on.
    On,
    /// Adapter powered off.
    Off,
    /// Adapter blocked by hardware or software rfkill.
    Blocked,
    /// Adapter transitioning between states.
    Transitioning,
}

/// Summary of a BlueZ adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// Adapter identifier.
    pub id: AdapterId,
    /// Whether the adapter is powered.
    pub powered: bool,
    /// Detailed adapter power state.
    pub power_state: PowerState,
    /// Whether discovery is active on this adapter.
    pub discovering: bool,
}

/// Device icon category mapped from BlueZ `Icon`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceIcon {
    /// Audio headphones or headset.
    Headphones,
    /// Audio speaker.
    Speaker,
    /// Keyboard.
    Keyboard,
    /// Mouse or trackpad.
    Mouse,
    /// Game controller.
    Gamepad,
    /// Phone.
    Phone,
    /// Computer.
    Computer,
    /// Other or unrecognised icon.
    Other,
}

/// Summary of a Bluetooth device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    /// Validated device identifier.
    pub id: DeviceId,
    /// Sanitised device alias.
    pub alias: String,
    /// Mapped icon category.
    pub icon: DeviceIcon,
    /// Whether the device is paired.
    pub paired: bool,
    /// Whether the device is trusted.
    pub trusted: bool,
    /// Whether the device is currently connected.
    pub connected: bool,
    /// Whether BlueZ has resolved GATT/SDP services.
    pub services_resolved: bool,
    /// Battery percentage (0..=100), if reported via `Battery1`.
    pub battery: Option<u8>,
    /// Signal strength in dBm during discovery.
    pub rssi: Option<i16>,
    /// Whether the device advertises A2DP/HFP audio UUIDs.
    pub audio: bool,
}

/// Full snapshot of Bluetooth adapters and devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothState {
    /// Known adapters.
    pub adapters: Vec<Adapter>,
    /// Known devices.
    pub devices: Vec<BtDevice>,
}

/// Discovery transport filter (`SetDiscoveryFilter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Both BR/EDR and LE.
    Auto,
    /// Classic Bluetooth BR/EDR only.
    BrEdr,
    /// Bluetooth Low Energy only.
    Le,
}

/// Filter passed to `Bluetooth::start_discovery`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoveryFilter {
    /// Radio transport filter.
    pub transport: Transport,
    /// Optional minimum RSSI threshold in dBm.
    pub min_rssi: Option<i16>,
}

/// Well-known Bluetooth profile UUIDs for `Bluetooth::connect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileUuid {
    /// A2DP Audio Sink (`0000110b-...`).
    A2dpSink,
    /// Hands-Free Profile (`0000111e-...`).
    Hfp,
    /// Headset Profile (`00001108-...`).
    Hsp,
    /// Human Interface Device (`00001124-...`).
    Hid,
    /// Any other profile UUID.
    Other(Uuid128),
}

impl ProfileUuid {
    /// Return the 36-character lowercase Bluetooth profile UUID string.
    ///
    /// ```
    /// use ouro_system::bluetooth::ProfileUuid;
    ///
    /// assert_eq!(
    ///     ProfileUuid::A2dpSink.as_uuid_str(),
    ///     "0000110b-0000-1000-8000-00805f9b34fb"
    /// );
    /// ```
    #[must_use]
    pub fn as_uuid_str(&self) -> &str {
        match self {
            Self::A2dpSink => "0000110b-0000-1000-8000-00805f9b34fb",
            Self::Hfp => "0000111e-0000-1000-8000-00805f9b34fb",
            Self::Hsp => "00001108-0000-1000-8000-00805f9b34fb",
            Self::Hid => "00001124-0000-1000-8000-00805f9b34fb",
            Self::Other(u) => u.as_str(),
        }
    }
}

/// RAII guard holding an active Bluetooth discovery session (`StopDiscovery` on drop).
pub struct DiscoveryGuard {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl DiscoveryGuard {
    /// Construct a guard with a cleanup callback invoked on drop.
    #[must_use]
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }
}

impl std::fmt::Debug for DiscoveryGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoveryGuard").finish_non_exhaustive()
    }
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        if let Some(cb) = self.on_drop.take() {
            cb();
        }
    }
}

/// Kind of inbound BlueZ pairing prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingKind {
    /// Confirm that the 6-digit passkey matches the remote device.
    Confirm(u32),
    /// Display a passkey for the user to type on the remote device.
    Display(u32),
    /// Authorise pairing without a passkey.
    Authorize,
    /// Authorise access to a specific service UUID.
    AuthorizeService(Uuid128),
    /// Request a legacy PIN code string.
    RequestPin,
    /// Request a numeric passkey.
    RequestPasskey,
}

/// Wipe-on-drop secret buffer for Bluetooth PINs and passkeys (zero `unsafe`, `zeroize`).
///
/// Intentionally does not implement `Debug` or `Clone`.
#[cfg(feature = "bluetooth-agent")]
pub struct SecretCode(String);

#[cfg(feature = "bluetooth-agent")]
impl SecretCode {
    /// Wrap a user-entered PIN or passkey string; wiped on drop.
    #[must_use]
    pub fn new(code: String) -> Self {
        Self(code)
    }

    /// Borrow the secret code bytes for immediate D-Bus reply encoding.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(feature = "bluetooth-agent")]
impl Drop for SecretCode {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// User response to an inbound BlueZ pairing request (`bluetooth-agent` feature).
#[cfg(feature = "bluetooth-agent")]
pub enum PairingReply {
    /// Accept or reject a confirmation/authorisation request.
    Confirm(bool),
    /// Legacy PIN code reply (wiped on drop).
    Pin(SecretCode),
    /// Numeric passkey reply (wiped on drop).
    Passkey(SecretCode),
}

/// Change events emitted by the Bluetooth backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BluetoothEvent {
    /// An adapter's properties changed.
    AdapterChanged(AdapterId),
    /// Adapters were added or removed.
    AdaptersChanged,
    /// A Bluetooth device appeared.
    DeviceAdded(DeviceId),
    /// A Bluetooth device was removed.
    DeviceRemoved(DeviceId),
    /// A Bluetooth device's state changed.
    DeviceChanged {
        /// Device identifier.
        id: DeviceId,
        /// Connection state.
        connected: bool,
        /// Pairing state.
        paired: bool,
        /// Battery percentage, if known.
        battery: Option<u8>,
        /// RSSI in dBm, if known.
        rssi: Option<i16>,
    },
    /// Inbound BlueZ agent pairing prompt.
    PairingRequest {
        /// Pairing request identifier.
        id: PairingRequestId,
        /// Remote device identifier.
        device: DeviceId,
        /// Prompt kind.
        kind: PairingKind,
    },
    /// Pairing finished with success or failure.
    PairingFinished {
        /// Remote device identifier.
        device: DeviceId,
        /// Whether pairing succeeded.
        ok: bool,
    },
    /// Diagnostic event when a device flaps connect/disconnect above threshold.
    Unstable {
        /// Flapping device identifier.
        device: DeviceId,
    },
}

/// Synchronous, event-driven BlueZ Bluetooth backend trait (`CORE-012b`).
pub trait Bluetooth: Send + Sync {
    /// Return a fresh, bounded snapshot of adapters and devices.
    fn snapshot(&self) -> Result<BluetoothState, SystemError>;
    /// Power on or off a specific adapter or all adapters (via BlueZ D-Bus only).
    fn set_powered(&self, adapter: Option<&AdapterId>, on: bool) -> Result<(), SystemError>;
    /// Start discovery; stops automatically when the returned guard drops.
    fn start_discovery(
        &self,
        adapter: Option<&AdapterId>,
        filter: &DiscoveryFilter,
    ) -> Result<DiscoveryGuard, SystemError>;
    /// Connect to a device (optionally targeting a specific profile UUID).
    fn connect(&self, dev: &DeviceId, profile: Option<ProfileUuid>) -> Result<(), SystemError>;
    /// Disconnect a device.
    fn disconnect(&self, dev: &DeviceId) -> Result<(), SystemError>;
    /// Pair with a device.
    fn pair(&self, dev: &DeviceId) -> Result<(), SystemError>;
    /// Cancel an in-progress pairing operation.
    fn cancel_pairing(&self, dev: &DeviceId) -> Result<(), SystemError>;
    /// Mark or unmark a device as trusted.
    fn set_trusted(&self, dev: &DeviceId, on: bool) -> Result<(), SystemError>;
    /// Remove a device from its adapter (`Adapter1.RemoveDevice`).
    fn forget(&self, dev: &DeviceId) -> Result<(), SystemError>;
    /// Answer an inbound BlueZ pairing prompt (`bluetooth-agent` feature).
    #[cfg(feature = "bluetooth-agent")]
    fn respond_pairing(
        &self,
        req: PairingRequestId,
        reply: PairingReply,
    ) -> Result<(), SystemError>;
}
