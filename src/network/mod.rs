//! Network backend base traits and plain data types (`CORE-012a`).

use crate::{Permission, SystemError};

/// Opaque NetworkManager device identifier.
///
/// ```
/// use ouro_system::network::DeviceId;
///
/// let id = DeviceId::new("wlan0");
/// assert_eq!(id.as_str(), "wlan0");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceId(Box<str>);

impl DeviceId {
    /// Construct a device identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Opaque NetworkManager saved profile identifier (UUID).
///
/// ```
/// use ouro_system::network::ProfileId;
///
/// let id = ProfileId::new("00000000-0000-0000-0000-000000000000");
/// assert_eq!(id.as_str().len(), 36);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProfileId(Box<str>);

impl ProfileId {
    /// Construct a profile identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Opaque NetworkManager active connection identifier.
///
/// ```
/// use ouro_system::network::ActiveId;
///
/// let id = ActiveId::new("active-1");
/// assert_eq!(id.as_str(), "active-1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActiveId(Box<str>);

impl ActiveId {
    /// Construct an active connection identifier.
    #[must_use]
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow the identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Raw Wi-Fi SSID bytes (matched as raw bytes; displayed lossy-UTF-8 with control chars stripped).
///
/// ```
/// use ouro_system::network::Ssid;
///
/// let ssid = Ssid::from_bytes(b"HomeNet".to_vec());
/// assert_eq!(ssid.as_bytes(), b"HomeNet");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ssid(Vec<u8>);

impl Ssid {
    /// Construct an SSID from raw bytes.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Borrow the raw SSID bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Radio switch targets for airplane mode (`Network::set_radios`).
///
/// ```
/// use ouro_system::network::Radios;
///
/// let off = Radios { wifi: false, wwan: false };
/// assert!(!off.wifi && !off.wwan);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Radios {
    /// Desired Wi-Fi software radio state.
    pub wifi: bool,
    /// Desired WWAN software radio state.
    pub wwan: bool,
}

/// Request to connect to a Wi-Fi network without passing any secret in-process.
///
/// ```
/// use ouro_system::network::{ConnectRequest, Ssid};
///
/// let req = ConnectRequest {
///     ssid: Ssid::from_bytes(b"Cafe".to_vec()),
///     device: None,
///     accept_open: false,
/// };
/// assert!(!req.accept_open);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectRequest {
    /// Target SSID bytes.
    pub ssid: Ssid,
    /// Optional specific Wi-Fi device.
    pub device: Option<DeviceId>,
    /// Explicit user confirmation required to create a profile for an open network.
    pub accept_open: bool,
}

/// Global NetworkManager state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NmState {
    /// State unknown.
    Unknown,
    /// Networking disabled / asleep.
    Asleep,
    /// Disconnected.
    Disconnected,
    /// Disconnecting.
    Disconnecting,
    /// Connecting.
    Connecting,
    /// Local-only connectivity.
    ConnectedLocal,
    /// Site-local connectivity.
    ConnectedSite,
    /// Global connectivity.
    ConnectedGlobal,
}

/// NetworkManager connectivity check result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connectivity {
    /// Connectivity unknown.
    Unknown,
    /// No connectivity.
    None,
    /// Behind a captive portal.
    Portal,
    /// Limited connectivity.
    Limited,
    /// Full connectivity.
    Full,
}

/// Network device category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// Wired Ethernet interface.
    Ethernet,
    /// Wireless 802.11 interface.
    Wifi,
    /// WireGuard tunnel interface.
    WireGuard,
    /// TUN/TAP interface.
    Tun,
    /// Any other device kind.
    Other,
}

/// NetworkManager device state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    /// State unknown.
    Unknown,
    /// Device unmanaged by NetworkManager.
    Unmanaged,
    /// Device unavailable.
    Unavailable,
    /// Device disconnected.
    Disconnected,
    /// Preparing connection.
    Prepare,
    /// Configuring connection.
    Config,
    /// Waiting for secrets/authentication.
    NeedAuth,
    /// Configuring IP addresses.
    IpConfig,
    /// Checking IP connectivity.
    IpCheck,
    /// Waiting for secondary connections.
    Secondaries,
    /// Device activated.
    Activated,
    /// Deactivating.
    Deactivating,
    /// Activation failed.
    Failed,
}

/// Summary of a network device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Device identifier.
    pub id: DeviceId,
    /// Device category.
    pub kind: DeviceKind,
    /// Current device state.
    pub state: DeviceState,
    /// Kernel interface name (for example `wlan0`).
    pub iface: Box<str>,
    /// Whether NetworkManager manages this device.
    pub managed: bool,
}

/// Wi-Fi AP security classification derived from NM AP flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// Open unencrypted network.
    Open,
    /// Enhanced Open (OWE).
    Owe,
    /// Legacy WEP (refused for quick-control creation).
    Wep,
    /// WPA/WPA2-PSK.
    WpaPsk,
    /// WPA3-SAE.
    Sae,
    /// 802.1X Enterprise (refused for quick-control creation).
    Enterprise,
}

/// Wi-Fi frequency band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Band {
    /// 2.4 GHz band.
    Band2_4Ghz,
    /// 5 GHz band.
    Band5Ghz,
    /// 6 GHz band.
    Band6Ghz,
    /// Unknown or unrecognised frequency.
    Unknown,
}

/// Deduplicated visible Wi-Fi network summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    /// Raw SSID bytes.
    pub ssid: Ssid,
    /// Signal strength percentage (0..=100).
    pub strength: u8,
    /// Security class.
    pub security: Security,
    /// Frequency band.
    pub band: Band,
    /// Whether this network is currently active.
    pub active: bool,
    /// Matching saved profile, if any.
    pub known: Option<ProfileId>,
}

/// Saved NetworkManager profile category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    /// Wi-Fi profile.
    Wifi,
    /// Wired Ethernet profile.
    Ethernet,
    /// Generic VPN profile.
    Vpn,
    /// WireGuard profile.
    WireGuard,
    /// Any other profile type.
    Other,
}

/// Summary of a saved NetworkManager connection profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Profile identifier.
    pub id: ProfileId,
    /// Display name (sanitised).
    pub name: String,
    /// Profile category.
    pub kind: ProfileKind,
    /// Whether autoconnect is enabled.
    pub autoconnect: bool,
    /// Associated SSID for Wi-Fi profiles.
    pub ssid: Option<Ssid>,
}

/// State of an active NetworkManager connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveState {
    /// State unknown.
    Unknown,
    /// Activating.
    Activating,
    /// Activated.
    Activated,
    /// Deactivating.
    Deactivating,
    /// Deactivated.
    Deactivated,
}

/// Reason an activation changed state or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationReason {
    /// Normal or unspecified transition.
    None,
    /// User disconnected.
    UserDisconnected,
    /// Device disconnected.
    DeviceDisconnected,
    /// Password rejected, cancelled, or no secret agent running (`NoSecrets`).
    SecretsUnavailable,
    /// DHCP or IP configuration failed.
    IpConfigUnavailable,
    /// Other NetworkManager reason code.
    Other(u32),
}

/// Summary of an active NetworkManager connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveConnection {
    /// Active connection identifier.
    pub id: ActiveId,
    /// Underlying saved profile identifier.
    pub profile: ProfileId,
    /// Connection category.
    pub kind: ProfileKind,
    /// Activation state.
    pub state: ActiveState,
    /// Whether this active connection is a VPN.
    pub is_vpn: bool,
    /// Devices participating in this connection.
    pub devices: Vec<DeviceId>,
}

/// NetworkManager permission answers from `GetPermissions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetPermissions {
    /// `org.freedesktop.NetworkManager.network-control`.
    pub network_control: Permission,
    /// `org.freedesktop.NetworkManager.enable-disable-wifi`.
    pub enable_disable_wifi: Permission,
    /// `org.freedesktop.NetworkManager.enable-disable-wwan`.
    pub enable_disable_wwan: Permission,
    /// `org.freedesktop.NetworkManager.wifi.scan`.
    pub wifi_scan: Permission,
    /// `org.freedesktop.NetworkManager.settings.modify.own`.
    pub modify_own: Permission,
    /// `org.freedesktop.NetworkManager.settings.modify.system`.
    pub modify_system: Permission,
}

/// Full snapshot of NetworkManager state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkState {
    /// Global networking toggle.
    pub networking_enabled: bool,
    /// Software Wi-Fi switch.
    pub wifi_enabled: bool,
    /// Hardware Wi-Fi rfkill state (`false` means hardware-blocked).
    pub wifi_hw_enabled: bool,
    /// Global NM state.
    pub state: NmState,
    /// Connectivity check result.
    pub connectivity: Connectivity,
    /// Primary active connection, if any.
    pub primary: Option<ActiveId>,
    /// Known devices.
    pub devices: Vec<Device>,
    /// Deduplicated visible Wi-Fi networks.
    pub networks: Vec<WifiNetwork>,
    /// Saved profiles.
    pub profiles: Vec<Profile>,
    /// Active connections.
    pub active: Vec<ActiveConnection>,
    /// Effective NetworkManager permissions.
    pub permissions: NetPermissions,
}

/// Mullvad VPN tunnel state (`CORE-012a`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelState {
    /// Tunnel disconnected.
    Disconnected,
    /// Tunnel connecting.
    Connecting,
    /// Tunnel connected at the reported location.
    Connected {
        /// Sanitised relay location string.
        location: String,
    },
    /// Daemon reported an error or stopped.
    Error,
    /// Traffic blocked by Mullvad lockdown mode.
    Blocked,
}

/// Change events emitted by the network backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkEvent {
    /// Global NetworkManager state changed.
    State(NmState),
    /// Global connectivity changed.
    Connectivity(Connectivity),
    /// Software or hardware Wi-Fi switch changed.
    WifiEnabled {
        /// Software switch state.
        sw: bool,
        /// Hardware switch state.
        hw: bool,
    },
    /// Active connection state transition.
    Activation {
        /// Active connection identifier.
        id: ActiveId,
        /// New activation state.
        state: ActiveState,
        /// Transition reason.
        reason: ActivationReason,
    },
    /// Device list or device properties changed.
    DevicesChanged,
    /// Visible Wi-Fi networks changed for a device.
    NetworksChanged {
        /// Wi-Fi device identifier.
        device: DeviceId,
    },
    /// Saved profiles changed.
    ProfilesChanged,
    /// Active connections list changed.
    ActiveChanged,
    /// NetworkManager permissions changed (`CheckPermissions`).
    PermissionsChanged,
    /// Mullvad tunnel state changed.
    Mullvad(TunnelState),
}

/// Synchronous, event-driven NetworkManager backend trait (`CORE-012a`).
pub trait Network: Send + Sync {
    /// Return a fresh, bounded snapshot of network state.
    fn snapshot(&self) -> Result<NetworkState, SystemError>;
    /// Enable or disable global networking (`NM.Enable`).
    fn set_networking_enabled(&self, on: bool) -> Result<(), SystemError>;
    /// Enable or disable the Wi-Fi software radio (`WirelessEnabled`).
    fn set_wifi_enabled(&self, on: bool) -> Result<(), SystemError>;
    /// Set Wi-Fi and WWAN software radios for airplane mode (via D-Bus only).
    fn set_radios(&self, radios: Radios) -> Result<(), SystemError>;
    /// Request a Wi-Fi scan on a specific device or all Wi-Fi devices.
    fn request_scan(&self, device: Option<&DeviceId>) -> Result<(), SystemError>;
    /// Connect to a known or new Wi-Fi network without passing secrets in-process.
    fn connect_wifi(&self, req: &ConnectRequest) -> Result<ActiveId, SystemError>;
    /// Activate an existing saved profile.
    fn activate(
        &self,
        profile: &ProfileId,
        device: Option<&DeviceId>,
    ) -> Result<ActiveId, SystemError>;
    /// Deactivate an active connection (Wi-Fi, Ethernet, VPN, WireGuard).
    fn deactivate(&self, active: &ActiveId) -> Result<(), SystemError>;
    /// Disconnect a network device.
    fn disconnect_device(&self, device: &DeviceId) -> Result<(), SystemError>;
    /// Delete a user-owned saved profile; system-wide profiles return `SeparatePathRequired { command: None }`.
    fn forget_own(&self, profile: &ProfileId) -> Result<(), SystemError>;
}

/// Optional Mullvad VPN tunnel control trait (`CORE-012a`, feature `mullvad`).
#[cfg(feature = "mullvad")]
pub trait Mullvad: Send + Sync {
    /// Read the current Mullvad tunnel state.
    fn state(&self) -> Result<TunnelState, SystemError>;
    /// Connect the Mullvad tunnel.
    fn connect(&self) -> Result<(), SystemError>;
    /// Disconnect the Mullvad tunnel.
    fn disconnect(&self) -> Result<(), SystemError>;
}

/// Confirmation-aware NetworkManager extension trait (`CORE-012a`, feature `confirm`).
#[cfg(feature = "confirm")]
pub trait NetworkConfirm: Network {
    /// Delete a saved profile; a system-wide profile returns `SeparatePathRequired` with the
    /// validated `/usr/bin/nmcli connection delete uuid <uuid>` console command before any
    /// acting call (after the settings read that decides ownership).
    fn forget(&self, profile: &ProfileId) -> Result<(), SystemError>;
}
