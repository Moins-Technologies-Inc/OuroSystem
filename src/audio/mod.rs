//! Audio backend base traits and plain data types (`CORE-012c`).

use std::sync::Arc;

use crate::SystemError;

/// Stable PipeWire node identity (numeric id paired with `node.name` to guard against id reuse).
///
/// ```
/// use std::sync::Arc;
/// use ouro_system::audio::NodeKey;
///
/// let key = NodeKey { id: 42, name: Arc::from("alsa_output.pci") };
/// assert_eq!(key.id, 42);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NodeKey {
    /// Current PipeWire numeric node id.
    pub id: u32,
    /// Stable `node.name` string.
    pub name: Arc<str>,
}

/// Stable PipeWire device identity.
///
/// ```
/// use std::sync::Arc;
/// use ouro_system::audio::DeviceKey;
///
/// let key = DeviceKey { id: 7, name: Arc::from("bluez_card.AA_BB") };
/// assert_eq!(key.id, 7);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceKey {
    /// Current PipeWire numeric device id.
    pub id: u32,
    /// Stable `device.name` string.
    pub name: Arc<str>,
}

/// PipeWire card profile index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProfileIndex(pub u32);

/// PipeWire device route (port) index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RouteIndex(pub u32);

/// Audio endpoint (sink or source) summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Stable node key.
    pub key: NodeKey,
    /// Sanitised human-readable description.
    pub description: String,
    /// Volume percentage on WirePlumber's cubic scale (0..=150).
    pub volume: u16,
    /// Whether the endpoint is muted.
    pub muted: bool,
    /// Owning audio device, if any.
    pub device: Option<DeviceKey>,
    /// Whether this endpoint belongs to a Bluetooth device.
    pub bluetooth: bool,
}

/// Per-application audio stream summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    /// Stable node key.
    pub key: NodeKey,
    /// Sanitised application label.
    pub app_name: String,
    /// Volume percentage on WirePlumber's cubic scale.
    pub volume: u16,
    /// Whether the stream is muted.
    pub muted: bool,
    /// Whether this is a playback (true) or capture (false) stream.
    pub playback: bool,
}

/// Underlying audio device API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceApi {
    /// ALSA hardware device.
    Alsa,
    /// BlueZ 5 Bluetooth audio device.
    Bluez5,
    /// Any other PipeWire device API.
    Other,
}

/// Classification of an audio device profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileKind {
    /// Bluetooth A2DP playback profile with codec name.
    A2dp {
        /// Codec identifier (for example `ldac`, `aac`, `sbc`).
        codec: Box<str>,
    },
    /// Bluetooth HSP/HFP headset profile with codec name.
    Headset {
        /// Codec identifier (for example `msbc`, `cvsd`).
        codec: Box<str>,
    },
    /// High-fidelity ALSA UCM profile.
    Hifi,
    /// Card turned off.
    Off,
    /// Pro Audio profile.
    Pro,
    /// Any other profile kind.
    Other,
}

/// Selectable profile on an [`AudioDevice`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Profile index for `set_profile`.
    pub index: ProfileIndex,
    /// Internal profile name.
    pub name: String,
    /// Sanitised profile description.
    pub description: String,
    /// Classified profile kind.
    pub kind: ProfileKind,
    /// Whether this profile is currently available.
    pub available: bool,
}

/// Selectable route (port) on an [`AudioDevice`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Route index for `set_route`.
    pub index: RouteIndex,
    /// Internal route name.
    pub name: String,
    /// Sanitised route description.
    pub description: String,
    /// Whether this route is currently available.
    pub available: bool,
}

/// PipeWire audio card / device summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    /// Stable device key.
    pub key: DeviceKey,
    /// Sanitised device description.
    pub description: String,
    /// Device API.
    pub api: DeviceApi,
    /// Available profiles.
    pub profiles: Vec<Profile>,
    /// Currently active profile index, if known.
    pub active_profile: Option<ProfileIndex>,
    /// Available routes (ports).
    pub routes: Vec<Route>,
}

/// Full snapshot of PipeWire audio state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioState {
    /// Output sinks.
    pub sinks: Vec<Endpoint>,
    /// Input sources.
    pub sources: Vec<Endpoint>,
    /// Per-application streams.
    pub streams: Vec<Stream>,
    /// Audio devices (cards).
    pub devices: Vec<AudioDevice>,
    /// Effective default output sink.
    pub default_sink: Option<NodeKey>,
    /// Effective default input source.
    pub default_source: Option<NodeKey>,
    /// User-configured preferred sink name, if set.
    pub configured_sink: Option<Arc<str>>,
    /// User-configured preferred source name, if set.
    pub configured_source: Option<Arc<str>>,
    /// Diagnostic flag set when only PipeWire's `auto_null` dummy sink exists.
    pub only_dummy_output: bool,
}

/// Change events emitted by the audio backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioEvent {
    /// Volume or mute state changed for a node.
    Volume {
        /// Target node key.
        node: NodeKey,
        /// New volume percentage.
        volume: u16,
        /// New mute state.
        muted: bool,
    },
    /// Effective default sink or source changed.
    DefaultChanged {
        /// Effective default sink.
        sink: Option<NodeKey>,
        /// Effective default source.
        source: Option<NodeKey>,
    },
    /// Node list changed.
    NodesChanged,
    /// Device list changed.
    DevicesChanged,
    /// Active profile changed on a device.
    ProfileChanged {
        /// Target device key.
        device: DeviceKey,
        /// Active profile index, if any.
        profile: Option<ProfileIndex>,
    },
    /// Dummy-output diagnostic state changed.
    OnlyDummyOutput(bool),
}

/// Synchronous, event-driven PipeWire/WirePlumber audio backend trait (`CORE-012c`).
pub trait Audio: Send + Sync {
    /// Return a fresh, bounded snapshot of audio state.
    fn snapshot(&self) -> Result<AudioState, SystemError>;
    /// Set volume percentage on a specific node.
    fn set_volume(&self, node: &NodeKey, percent: u16) -> Result<(), SystemError>;
    /// Set mute state on a specific node.
    fn set_muted(&self, node: &NodeKey, muted: bool) -> Result<(), SystemError>;
    /// Set the default sink or source.
    fn set_default(&self, node: &NodeKey) -> Result<(), SystemError>;
    /// Switch the active profile on an audio device.
    fn set_profile(&self, device: &DeviceKey, profile: ProfileIndex) -> Result<(), SystemError>;
    /// Switch the active route (port) on an audio device.
    fn set_route(&self, device: &DeviceKey, route: RouteIndex) -> Result<(), SystemError>;
    /// Set volume percentage on `@DEFAULT_AUDIO_SINK@`.
    fn set_default_sink_volume(&self, percent: u16) -> Result<(), SystemError>;
    /// Set mute state on `@DEFAULT_AUDIO_SINK@`.
    fn set_default_sink_muted(&self, muted: bool) -> Result<(), SystemError>;
}
