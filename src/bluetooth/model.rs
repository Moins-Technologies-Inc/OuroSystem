//! Pure BlueZ data projection, validation, rfkill read-only check, and flap detection
//! (`CORE-012b` Slice 1).

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use ouro_ipc::Props;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::bluetooth::clients::{ADAPTER1_IFACE, BATTERY1_IFACE, DEVICE1_IFACE};
use crate::bluetooth::{
    Adapter, AdapterId, BluetoothState, BtDevice, DeviceIcon, DeviceId, PowerState,
};
use crate::sysfs::read_string_bounded;
use crate::text::sanitize_text;

/// Map of D-Bus interface name to its property dictionary for one BlueZ object.
pub type InterfaceMap = HashMap<String, Props>;

/// Wire reply type of `org.freedesktop.DBus.ObjectManager.GetManagedObjects`.
pub type ManagedObjects = HashMap<OwnedObjectPath, InterfaceMap>;

/// Default Linux sysfs root for read-only rfkill hard-block checks (never written).
pub const DEFAULT_RFKILL_SYSFS_ROOT: &str = "/sys/class/rfkill";

/// Well-known Bluetooth audio profile UUIDs (A2DP, HSP, HFP, LE Audio BAP/ASCS/PACS).
const AUDIO_UUIDS: &[&str] = &[
    "0000110a-0000-1000-8000-00805f9b34fb", // A2DP Audio Source
    "0000110b-0000-1000-8000-00805f9b34fb", // A2DP Audio Sink
    "0000110d-0000-1000-8000-00805f9b34fb", // Advanced Audio Distribution
    "00001108-0000-1000-8000-00805f9b34fb", // Headset (HSP)
    "00001112-0000-1000-8000-00805f9b34fb", // Headset Audio Gateway
    "0000111e-0000-1000-8000-00805f9b34fb", // Handsfree (HFP)
    "0000111f-0000-1000-8000-00805f9b34fb", // Handsfree Audio Gateway
    "0000184e-0000-1000-8000-00805f9b34fb", // LE Audio ASCS
    "00001850-0000-1000-8000-00805f9b34fb", // LE Audio PACS
    "00001853-0000-1000-8000-00805f9b34fb", // LE Audio TMAS
];

/// Validate a colon-separated 48-bit Bluetooth MAC address (`XX:XX:XX:XX:XX:XX`).
///
/// ```
/// use ouro_system::bluetooth::valid_address;
///
/// assert!(valid_address("AA:BB:CC:DD:EE:FF"));
/// assert!(!valid_address("AA-BB-CC-DD-EE-FF"));
/// assert!(!valid_address("not-a-mac"));
/// ```
#[must_use]
pub fn valid_address(addr: &str) -> bool {
    let bytes = addr.as_bytes();
    if bytes.len() != 17 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if idx % 3 == 2 {
            if b != b':' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Split and validate a [`DeviceId`] of the form `"<adapter>/<MAC>"`.
///
/// ```
/// use ouro_system::bluetooth::{DeviceId, parse_device_id};
///
/// let id = DeviceId::new("hci0/AA:BB:CC:DD:EE:FF");
/// assert_eq!(parse_device_id(&id), Some(("hci0", "AA:BB:CC:DD:EE:FF")));
/// assert_eq!(parse_device_id(&DeviceId::new("hci0/bad")), None);
/// ```
#[must_use]
pub fn parse_device_id(id: &DeviceId) -> Option<(&str, &str)> {
    let (adapter, addr) = id.as_str().split_once('/')?;
    if adapter.is_empty()
        || adapter.contains('/')
        || adapter.bytes().any(|b| b == 0 || b.is_ascii_control())
    {
        return None;
    }
    if !valid_address(addr) {
        return None;
    }
    Some((adapter, addr))
}

/// Parse a BlueZ `Adapter1.PowerState` string into [`PowerState`].
///
/// Returns `(state, unknown_raw)`. Per `CORE-012b` matrix row 1 F3, an unknown string is **not**
/// treated as `Malformed`: it falls back to `powered` (`On`/`Off`) and sets `unknown_raw = true`
/// so the caller can warn once.
///
/// ```
/// use ouro_system::bluetooth::{PowerState, parse_power_state};
///
/// assert_eq!(parse_power_state(Some("off-blocked"), false), (PowerState::Blocked, false));
/// assert_eq!(parse_power_state(Some("unknown-v2"), true), (PowerState::On, true));
/// ```
#[must_use]
pub fn parse_power_state(raw: Option<&str>, powered: bool) -> (PowerState, bool) {
    match raw {
        Some("on") => (PowerState::On, false),
        Some("off") => (PowerState::Off, false),
        Some("off-blocked") => (PowerState::Blocked, false),
        Some("off-enabling" | "on-disabling") => (PowerState::Transitioning, false),
        None => (
            if powered {
                PowerState::On
            } else {
                PowerState::Off
            },
            false,
        ),
        Some(_) => (
            if powered {
                PowerState::On
            } else {
                PowerState::Off
            },
            true,
        ),
    }
}

/// Map a BlueZ `Device1.Icon` string to a [`DeviceIcon`] category.
///
/// ```
/// use ouro_system::bluetooth::{DeviceIcon, map_icon};
///
/// assert_eq!(map_icon(Some("audio-headphones")), DeviceIcon::Headphones);
/// assert_eq!(map_icon(None), DeviceIcon::Other);
/// ```
#[must_use]
pub fn map_icon(raw: Option<&str>) -> DeviceIcon {
    match raw {
        Some("audio-headset" | "audio-headphones") => DeviceIcon::Headphones,
        Some("audio-speakers" | "audio-card") => DeviceIcon::Speaker,
        Some("input-keyboard") => DeviceIcon::Keyboard,
        Some("input-mouse" | "input-tablet" | "input-touchpad") => DeviceIcon::Mouse,
        Some("input-gaming") => DeviceIcon::Gamepad,
        Some("phone") => DeviceIcon::Phone,
        Some("computer") => DeviceIcon::Computer,
        _ => DeviceIcon::Other,
    }
}

/// Return `true` if `uuid` is a recognised Bluetooth audio profile UUID (case-insensitive).
///
/// ```
/// use ouro_system::bluetooth::is_audio_uuid;
///
/// assert!(is_audio_uuid("0000110b-0000-1000-8000-00805f9b34fb"));
/// assert!(!is_audio_uuid("00001124-0000-1000-8000-00805f9b34fb"));
/// ```
#[must_use]
pub fn is_audio_uuid(uuid: &str) -> bool {
    AUDIO_UUIDS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(uuid))
}

/// Return `true` if any UUID in `uuids` is a Bluetooth audio profile UUID.
///
/// ```
/// use ouro_system::bluetooth::has_audio_uuid;
///
/// assert!(has_audio_uuid(&["0000111e-0000-1000-8000-00805f9b34fb".to_owned()]));
/// assert!(!has_audio_uuid(&[]));
/// ```
#[must_use]
pub fn has_audio_uuid(uuids: &[String]) -> bool {
    uuids.iter().any(|u| is_audio_uuid(u))
}

/// Extract the adapter identifier (`hci0`) from a BlueZ object path (`/org/bluez/hci0/...`).
#[must_use]
pub(crate) fn adapter_id_from_path(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/org/bluez/")?;
    let adapter = rest.split('/').next()?;
    if adapter.is_empty() {
        return None;
    }
    Some(adapter)
}

/// Extract the parent adapter path (`/org/bluez/hci0`) from a device object path.
#[must_use]
pub(crate) fn adapter_path_from_device_path(path: &str) -> Option<String> {
    let adapter = adapter_id_from_path(path)?;
    Some(format!("/org/bluez/{adapter}"))
}

/// Return `true` if a device has no human-readable name (address-only).
#[must_use]
pub(crate) fn is_unnamed_device(name: Option<&str>, alias: &str, address: &str) -> bool {
    if name.is_some_and(|n| !n.trim().is_empty()) {
        return false;
    }
    let trimmed = alias.trim();
    if trimmed.is_empty() {
        return true;
    }
    let norm_alias: String = trimmed
        .chars()
        .map(|c| {
            if c == '-' {
                ':'
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect();
    let norm_addr = address.to_ascii_uppercase();
    norm_alias == norm_addr
}

/// Read a boolean property from a BlueZ property map.
pub(crate) fn prop_bool(props: &Props, key: &str) -> Option<bool> {
    props.get(key).and_then(|v| bool::try_from(v).ok())
}

/// Read a string property from a BlueZ property map.
pub(crate) fn prop_str<'a>(props: &'a Props, key: &str) -> Option<&'a str> {
    props.get(key).and_then(|v| <&str>::try_from(v).ok())
}

/// Read a `u8` property from a BlueZ property map.
pub(crate) fn prop_u8(props: &Props, key: &str) -> Option<u8> {
    props.get(key).and_then(|v| u8::try_from(v).ok())
}

/// Read an `i16` property from a BlueZ property map.
pub(crate) fn prop_i16(props: &Props, key: &str) -> Option<i16> {
    props.get(key).and_then(|v| i16::try_from(v).ok())
}

/// Read a `Vec<String>` property from a BlueZ property map.
pub(crate) fn prop_string_vec(props: &Props, key: &str) -> Option<Vec<String>> {
    let val = props.get(key)?;
    Vec::<String>::try_from(val.clone()).ok()
}

/// Parse an `Adapter` from an `org.bluez.Adapter1` property dictionary.
pub(crate) fn parse_adapter_props(
    path: &str,
    props: &Props,
    rfkill_root: Option<&Path>,
) -> Option<(Adapter, bool)> {
    let adapter_name = adapter_id_from_path(path)?;
    let powered = prop_bool(props, "Powered").unwrap_or(false);
    let raw_ps = prop_str(props, "PowerState");
    let (mut power_state, unknown_raw) = parse_power_state(raw_ps, powered);
    if power_state == PowerState::Blocked
        && let Some(root) = rfkill_root
        && rfkill_hard_blocked(root, adapter_name)
    {
        power_state = PowerState::Blocked;
    }
    let discovering = prop_bool(props, "Discovering").unwrap_or(false);
    Some((
        Adapter {
            id: AdapterId::new(adapter_name),
            powered,
            power_state,
            discovering,
        },
        unknown_raw,
    ))
}

/// Parsed device entry kept in the live cache (parsed fields, never raw `OwnedVariant` maps).
#[derive(Debug, Clone)]
pub(crate) struct ParsedDevice {
    pub(crate) adapter_path: String,
    pub(crate) address: String,
    pub(crate) has_name: bool,
    pub(crate) device: BtDevice,
}

/// Parse a [`ParsedDevice`] from `Device1` (and optional `Battery1`) property maps.
pub(crate) fn parse_device_props(
    path: &str,
    dev_props: &Props,
    bat_props: Option<&Props>,
    max_text_chars: usize,
) -> Option<ParsedDevice> {
    let adapter_name = adapter_id_from_path(path)?;
    let adapter_path = adapter_path_from_device_path(path)?;
    let raw_addr = prop_str(dev_props, "Address")?;
    if !valid_address(raw_addr) {
        return None;
    }
    let address = raw_addr.to_ascii_uppercase();
    let id = DeviceId::new(format!("{adapter_name}/{address}"));

    let name_opt = prop_str(dev_props, "Name");
    let raw_alias = prop_str(dev_props, "Alias")
        .or(name_opt)
        .unwrap_or(&address);
    let has_name = !is_unnamed_device(name_opt, raw_alias, &address);
    let alias = sanitize_text(raw_alias, max_text_chars);

    let icon = map_icon(prop_str(dev_props, "Icon"));
    let paired = prop_bool(dev_props, "Paired").unwrap_or(false);
    let trusted = prop_bool(dev_props, "Trusted").unwrap_or(false);
    let connected = prop_bool(dev_props, "Connected").unwrap_or(false);
    let services_resolved = prop_bool(dev_props, "ServicesResolved").unwrap_or(false);
    let rssi = prop_i16(dev_props, "RSSI");
    let audio = prop_string_vec(dev_props, "UUIDs")
        .as_deref()
        .is_some_and(has_audio_uuid);
    let battery = bat_props
        .and_then(|bp| prop_u8(bp, "Percentage"))
        .map(|pct| pct.min(100));

    Some(ParsedDevice {
        adapter_path,
        address,
        has_name,
        device: BtDevice {
            id,
            alias,
            icon,
            paired,
            trusted,
            connected,
            services_resolved,
            battery,
            rssi,
            audio,
        },
    })
}

/// Project a BlueZ `GetManagedObjects` map into a deterministic [`BluetoothState`].
///
/// Invalid MAC addresses are skipped; aliases are sanitised to `max_text_chars`; unnamed
/// (address-only) devices are omitted when `show_unnamed` is `false`.
///
/// ```
/// use std::collections::HashMap;
/// use ouro_system::bluetooth::project;
///
/// let state = project(&HashMap::new(), false, 256);
/// assert!(state.adapters.is_empty());
/// assert!(state.devices.is_empty());
/// ```
#[must_use]
pub fn project(
    objects: &ManagedObjects,
    show_unnamed: bool,
    max_text_chars: usize,
) -> BluetoothState {
    let mut adapters = Vec::new();
    let mut devices = Vec::new();

    for (path, ifaces) in objects {
        let path_str = path.as_str();
        if let Some(adapter_props) = ifaces.get(ADAPTER1_IFACE)
            && let Some((adapter, _unknown)) = parse_adapter_props(path_str, adapter_props, None)
        {
            adapters.push(adapter);
        }
        if let Some(dev_props) = ifaces.get(DEVICE1_IFACE) {
            let bat_props = ifaces.get(BATTERY1_IFACE);
            if let Some(parsed) = parse_device_props(path_str, dev_props, bat_props, max_text_chars)
                && (show_unnamed || parsed.has_name)
            {
                devices.push(parsed.device);
            }
        }
    }

    adapters.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    devices.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));

    BluetoothState { adapters, devices }
}

/// Read-only sysfs check for whether a Bluetooth adapter (`hciN`) is hardware-rfkill blocked
/// (`CORE-012b` §5, E18: never opens or writes `the kernel rfkill device`).
///
/// Scans `rfkill_root/rfkill*` for an entry whose `type` is `"bluetooth"` and `name` matches
/// `adapter_id`, then reads its `hard` attribute with `O_NOFOLLOW | O_CLOEXEC`.
///
/// ```
/// use std::path::Path;
/// use ouro_system::bluetooth::rfkill_hard_blocked;
///
/// assert!(!rfkill_hard_blocked(Path::new("/nonexistent/rfkill"), "hci0"));
/// ```
#[must_use]
pub fn rfkill_hard_blocked(rfkill_root: &Path, adapter_id: &str) -> bool {
    let Ok(entries) = fs::read_dir(rfkill_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if !name_str.starts_with("rfkill") {
            continue;
        }
        let dir = entry.path();
        let Ok(kind) = read_string_bounded(&dir.join("type"), 32) else {
            continue;
        };
        if kind.trim() != "bluetooth" {
            continue;
        }
        let Ok(dev_name) = read_string_bounded(&dir.join("name"), 64) else {
            continue;
        };
        if dev_name.trim() != adapter_id {
            continue;
        }
        if let Ok(hard) = read_string_bounded(&dir.join("hard"), 16) {
            return hard.trim() == "1";
        }
    }
    false
}

/// Diagnostic connect/disconnect flap detector (`CORE-012b` §1, §5).
///
/// Records per-device connection state transitions over a 60-second sliding window. Emits
/// `true` once when a device reaches `threshold_per_min` transitions within 60 seconds, and
/// never fires below `threshold_per_min`.
///
/// ```
/// use std::time::Instant;
/// use ouro_system::bluetooth::{DeviceId, FlapDetector};
///
/// let mut det = FlapDetector::new();
/// let dev = DeviceId::new("hci0/AA:BB:CC:DD:EE:FF");
/// let now = Instant::now();
/// assert!(!det.record_transition(&dev, now, 3));
/// assert!(!det.record_transition(&dev, now, 3));
/// assert!(det.record_transition(&dev, now, 3));
/// ```
#[derive(Debug, Default)]
pub struct FlapDetector {
    windows: HashMap<DeviceId, FlapWindow>,
}

#[derive(Debug, Default)]
struct FlapWindow {
    timestamps: VecDeque<Instant>,
    warned: bool,
}

impl FlapDetector {
    /// Sliding window length for connect/disconnect flap detection (60 seconds).
    const WINDOW: Duration = Duration::from_secs(60);

    /// Construct an empty flap detector.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a connect/disconnect transition for `device` at `now`.
    ///
    /// Returns `true` when the transition count in the last 60 seconds reaches
    /// `threshold_per_min` (once per unstable burst).
    pub fn record_transition(
        &mut self,
        device: &DeviceId,
        now: Instant,
        threshold_per_min: u8,
    ) -> bool {
        let threshold = usize::from(threshold_per_min.max(1));
        let entry = self.windows.entry(device.clone()).or_default();
        while let Some(&front) = entry.timestamps.front() {
            if now.saturating_duration_since(front) > Self::WINDOW {
                entry.timestamps.pop_front();
            } else {
                break;
            }
        }
        if entry.timestamps.len() < threshold {
            entry.warned = false;
        }
        entry.timestamps.push_back(now);
        if entry.timestamps.len() >= threshold && !entry.warned {
            entry.warned = true;
            return true;
        }
        false
    }

    /// Remove tracking state for a removed device.
    pub fn remove_device(&mut self, device: &DeviceId) {
        self.windows.remove(device);
    }

    /// Clear all flap tracking state.
    pub fn clear(&mut self) {
        self.windows.clear();
    }
}

/// Panic-free fuzzing entry point for `fuzz/fuzz_targets/bt_managed_objects.rs` (`CORE-012b` D6).
///
/// Builds a synthetic [`ManagedObjects`] map from arbitrary NUL-delimited bytes (including
/// unknown `PowerState` strings, missing interfaces, arbitrary MACs, icons, and battery values)
/// and runs [`project`].
///
/// ```
/// use ouro_system::bluetooth::parse_managed_objects_seed;
///
/// let state = parse_managed_objects_seed(b"hci0\0AA:BB:CC:DD:EE:FF\0Headset\0on\0audio-headphones\0");
/// assert_eq!(state.adapters.len(), 1);
/// assert_eq!(state.devices.len(), 1);
/// ```
#[must_use]
pub fn parse_managed_objects_seed(data: &[u8]) -> BluetoothState {
    let mut parts = data.split(|&b| b == 0);
    let adapter = parts
        .next()
        .map(|b| sanitize_text(&String::from_utf8_lossy(b), 16))
        .unwrap_or_default();
    let addr = parts
        .next()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let alias = parts
        .next()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let power_state = parts
        .next()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let icon = parts
        .next()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let flags = parts.next().and_then(|b| b.first().copied()).unwrap_or(0);
    let battery_pct = parts.next().and_then(|b| b.first().copied());

    let mut objects: ManagedObjects = HashMap::new();
    let adapter_clean: String = adapter
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if !adapter_clean.is_empty()
        && let Ok(adapter_path) = OwnedObjectPath::try_from(format!("/org/bluez/{adapter_clean}"))
    {
        let mut ap: Props = HashMap::new();
        if let Ok(v) = OwnedVariant::try_from(Variant::from((flags & 1) != 0)) {
            ap.insert("Powered".to_owned(), v);
        }
        if !power_state.is_empty()
            && let Ok(v) = OwnedVariant::try_from(Variant::from(power_state))
        {
            ap.insert("PowerState".to_owned(), v);
        }
        let mut a_ifaces: InterfaceMap = HashMap::new();
        a_ifaces.insert(ADAPTER1_IFACE.to_owned(), ap);
        objects.insert(adapter_path, a_ifaces);

        if let Ok(dev_path) =
            OwnedObjectPath::try_from(format!("/org/bluez/{adapter_clean}/dev_00"))
        {
            let mut dp: Props = HashMap::new();
            if let Ok(v) = OwnedVariant::try_from(Variant::from(addr)) {
                dp.insert("Address".to_owned(), v);
            }
            if let Ok(v) = OwnedVariant::try_from(Variant::from(alias.clone())) {
                dp.insert("Name".to_owned(), v);
            }
            if let Ok(v) = OwnedVariant::try_from(Variant::from(alias)) {
                dp.insert("Alias".to_owned(), v);
            }
            if let Ok(v) = OwnedVariant::try_from(Variant::from(icon)) {
                dp.insert("Icon".to_owned(), v);
            }
            let mut d_ifaces: InterfaceMap = HashMap::new();
            d_ifaces.insert(DEVICE1_IFACE.to_owned(), dp);
            if let Some(pct) = battery_pct {
                let mut bp: Props = HashMap::new();
                if let Ok(v) = OwnedVariant::try_from(Variant::from(pct)) {
                    bp.insert("Percentage".to_owned(), v);
                }
                d_ifaces.insert(BATTERY1_IFACE.to_owned(), bp);
            }
            objects.insert(dev_path, d_ifaces);
        }
    }

    project(&objects, (flags & 2) != 0, 256)
}
