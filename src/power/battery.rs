//! UPower and sysfs battery classification (`CORE-012e` normative rule).
//!
//! - System battery (UPower): `PowerSupply == true && Type == 2 (Battery)`.
//! - System battery (sysfs fallback): `type == "Battery" && scope != "Device"`.
//! - Peripherals (`PowerSupply == false` or sysfs `scope == "Device"`): never influence
//!   `on_battery`, `battery`, `Low` events, or `PlanSource::has_system_battery()`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use ouro_ipc::Props;
use zbus::OwnedVariant;

use crate::error::SystemError;
use crate::power::{Battery, BatteryKind, ChargeState, WarningLevel};
use crate::sysfs::read_string_bounded;
use crate::text::hash_identifier_u64;

/// Maximum sysfs attribute bytes read while inspecting `/sys/class/power_supply/*`.
const MAX_POWER_SUPPLY_ATTR_BYTES: usize = 64;

/// Classified battery record distinguishing system batteries from peripherals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedBattery {
    /// `true` iff this device is a system battery (laptop/UPS supply), never a peripheral.
    pub is_system_battery: bool,
    /// Parsed [`Battery`] summary.
    pub battery: Battery,
}

fn prop_bool(props: &Props, key: &str) -> Option<bool> {
    props.get(key).and_then(|v| bool::try_from(v).ok())
}

fn prop_u32(props: &Props, key: &str) -> Option<u32> {
    props.get(key).and_then(|v| u32::try_from(v).ok())
}

fn prop_i64(props: &Props, key: &str) -> Option<i64> {
    props.get(key).and_then(|v| i64::try_from(v).ok())
}

fn prop_f64(props: &Props, key: &str) -> Option<f64> {
    props.get(key).and_then(|v| f64::try_from(v).ok())
}

fn prop_str<'a>(props: &'a Props, key: &str) -> Option<&'a str> {
    props.get(key).and_then(|v| <&str>::try_from(v).ok())
}

/// Map a UPower `State` u32 into [`ChargeState`].
#[must_use]
pub const fn map_upower_charge_state(state: u32) -> ChargeState {
    match state {
        1 => ChargeState::Charging,
        2 => ChargeState::Discharging,
        3 => ChargeState::Empty,
        4 => ChargeState::FullyCharged,
        5 => ChargeState::PendingCharge,
        6 => ChargeState::PendingDischarge,
        _ => ChargeState::Unknown,
    }
}

/// Map a UPower `WarningLevel` u32 into [`WarningLevel`].
#[must_use]
pub const fn map_upower_warning_level(level: u32) -> WarningLevel {
    match level {
        3 => WarningLevel::Low,
        4 => WarningLevel::Critical,
        6 => WarningLevel::Action,
        _ => WarningLevel::None,
    }
}

/// Map a UPower `Type` u32 for a non-system peripheral device into [`BatteryKind`].
#[must_use]
const fn map_peripheral_kind(upower_type: u32) -> BatteryKind {
    match upower_type {
        5 => BatteryKind::Mouse,
        6 => BatteryKind::Keyboard,
        17 | 18 => BatteryKind::Headset,
        _ => BatteryKind::Other,
    }
}

/// Clamp a floating-point battery percentage to `0..=100` without panicking on NaN/Inf.
#[must_use]
fn clamp_percent(pct: f64) -> u8 {
    if !pct.is_finite() || pct <= 0.0 {
        return 0;
    }
    if pct >= 100.0 {
        return 100;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded = pct.round() as u8;
    rounded.min(100)
}

/// Combine UPower's warning level with `system.power.low_battery_percent` (for system batteries).
#[must_use]
fn effective_warning(
    base: WarningLevel,
    is_system: bool,
    percent: u8,
    state: ChargeState,
    low_battery_percent: u8,
) -> WarningLevel {
    if is_system
        && base == WarningLevel::None
        && matches!(state, ChargeState::Discharging | ChargeState::Empty)
        && percent <= low_battery_percent
    {
        WarningLevel::Low
    } else {
        base
    }
}

/// Classify a UPower device property map (`org.freedesktop.UPower.Device` `a{sv}`).
///
/// Returns `None` for non-battery supplies (such as `Type == 1` AC line power or `Type == 0`).
///
/// ```
/// use std::collections::HashMap;
/// use ouro_system::power::{BatteryKind, parse_upower_device_props};
/// use zbus::OwnedVariant;
///
/// let mut props = HashMap::new();
/// props.insert("PowerSupply".into(), OwnedVariant::from(true));
/// props.insert("Type".into(), OwnedVariant::from(2u32));
/// props.insert("Percentage".into(), OwnedVariant::from(80.0f64));
/// let bat = parse_upower_device_props(&props, 15).expect("battery");
/// assert!(bat.is_system_battery);
/// assert_eq!(bat.battery.kind, BatteryKind::System);
/// ```
#[must_use]
pub fn parse_upower_device_props(
    props: &Props,
    low_battery_percent: u8,
) -> Option<ClassifiedBattery> {
    let dev_type = prop_u32(props, "Type").unwrap_or(0);
    // Type 0 = Unknown, Type 1 = LinePower (AC adapter, not a battery).
    if dev_type == 0 || dev_type == 1 {
        return None;
    }

    let power_supply = prop_bool(props, "PowerSupply").unwrap_or(false);
    let is_system_battery = power_supply && dev_type == 2;
    let kind = if is_system_battery {
        BatteryKind::System
    } else {
        map_peripheral_kind(dev_type)
    };

    let percent = clamp_percent(prop_f64(props, "Percentage").unwrap_or(0.0));
    let state = map_upower_charge_state(prop_u32(props, "State").unwrap_or(0));
    let raw_warning = map_upower_warning_level(prop_u32(props, "WarningLevel").unwrap_or(0));
    let warning = effective_warning(
        raw_warning,
        is_system_battery,
        percent,
        state,
        low_battery_percent,
    );

    let time_to_empty = prop_i64(props, "TimeToEmpty")
        .filter(|&s| s > 0)
        .and_then(|s| u64::try_from(s).ok())
        .map(Duration::from_secs);
    let time_to_full = prop_i64(props, "TimeToFull")
        .filter(|&s| s > 0)
        .and_then(|s| u64::try_from(s).ok())
        .map(Duration::from_secs);
    let model = prop_str(props, "Model").unwrap_or("");
    let model_hash = if model.is_empty() {
        0
    } else {
        hash_identifier_u64(model)
    };

    Some(ClassifiedBattery {
        is_system_battery,
        battery: Battery {
            kind,
            model_hash,
            percent,
            state,
            time_to_empty,
            time_to_full,
            warning,
        },
    })
}

/// Map a Linux sysfs `status` string into [`ChargeState`].
#[must_use]
fn map_sysfs_status(status: &str) -> ChargeState {
    match status.trim() {
        "Charging" => ChargeState::Charging,
        "Discharging" => ChargeState::Discharging,
        "Full" => ChargeState::FullyCharged,
        "Not charging" => ChargeState::PendingCharge,
        _ => ChargeState::Unknown,
    }
}

/// Classify a single `/sys/class/power_supply/<entry>` directory (UPower-absent fallback).
///
/// Normative rule (`CORE-012e`): `type == "Battery"` and `scope != "Device"` (empty, missing, or
/// `"System"`) is a system battery; `scope == "Device"` is a peripheral; `Mains`/`USB` are
/// ignored. Never inspects the directory name prefix (`BAT*`).
pub fn classify_sysfs_power_supply(
    dir: &Path,
    low_battery_percent: u8,
) -> Result<Option<ClassifiedBattery>, SystemError> {
    let Ok(supply_type) = read_string_bounded(&dir.join("type"), MAX_POWER_SUPPLY_ATTR_BYTES)
    else {
        return Ok(None);
    };
    if supply_type.trim() != "Battery" {
        return Ok(None);
    }

    let scope =
        read_string_bounded(&dir.join("scope"), MAX_POWER_SUPPLY_ATTR_BYTES).unwrap_or_default();
    let is_system_battery = scope.trim() != "Device";
    let kind = if is_system_battery {
        BatteryKind::System
    } else {
        BatteryKind::Other
    };

    let percent = read_string_bounded(&dir.join("capacity"), MAX_POWER_SUPPLY_ATTR_BYTES)
        .ok()
        .and_then(|s| s.trim().parse::<u8>().ok())
        .unwrap_or(0)
        .min(100);
    let state = read_string_bounded(&dir.join("status"), MAX_POWER_SUPPLY_ATTR_BYTES)
        .map(|s| map_sysfs_status(&s))
        .unwrap_or(ChargeState::Unknown);
    let model = read_string_bounded(&dir.join("model_name"), MAX_POWER_SUPPLY_ATTR_BYTES)
        .unwrap_or_default();
    let model_hash = if model.trim().is_empty() {
        0
    } else {
        hash_identifier_u64(model.trim())
    };
    let warning = effective_warning(
        WarningLevel::None,
        is_system_battery,
        percent,
        state,
        low_battery_percent,
    );

    Ok(Some(ClassifiedBattery {
        is_system_battery,
        battery: Battery {
            kind,
            model_hash,
            percent,
            state,
            time_to_empty: None,
            time_to_full: None,
            warning,
        },
    }))
}

/// Scan a sysfs power-supply root directory (for example `/sys/class/power_supply`) and return
/// `(aggregate_system_battery, peripheral_batteries)`.
///
/// ```
/// use std::path::Path;
/// use ouro_system::power::scan_sysfs_batteries;
///
/// let (sys, periph) = scan_sysfs_batteries(Path::new("/nonexistent/power_supply"), 15).unwrap();
/// assert!(sys.is_none());
/// assert!(periph.is_empty());
/// ```
pub fn scan_sysfs_batteries(
    root: &Path,
    low_battery_percent: u8,
) -> Result<(Option<Battery>, Vec<Battery>), SystemError> {
    let Ok(entries) = fs::read_dir(root) else {
        return Ok((None, Vec::new()));
    };
    let mut system_bat: Option<Battery> = None;
    let mut peripherals = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(classified) = classify_sysfs_power_supply(&path, low_battery_percent)? {
            if classified.is_system_battery {
                if system_bat.is_none() {
                    system_bat = Some(classified.battery);
                }
            } else {
                peripherals.push(classified.battery);
            }
        }
    }

    Ok((system_bat, peripherals))
}

/// Pure fuzz-harness helper (`power_upower_props`): decode arbitrary bytes into a synthetic
/// UPower device property map and run [`parse_upower_device_props`] without panicking.
///
/// ```
/// use ouro_system::power::parse_upower_props_seed;
///
/// let _ = parse_upower_props_seed(&[1, 2, 75, 2, 1, 0, b'M', b'X']);
/// ```
#[must_use]
pub fn parse_upower_props_seed(data: &[u8]) -> Option<ClassifiedBattery> {
    let power_supply = data.first().is_some_and(|&b| (b & 1) != 0);
    let dev_type = u32::from(data.get(1).copied().unwrap_or(0));
    let pct = f64::from(data.get(2).copied().unwrap_or(0));
    let state = u32::from(data.get(3).copied().unwrap_or(0));
    let warning = u32::from(data.get(4).copied().unwrap_or(0));
    let low_pct = data.get(5).copied().unwrap_or(15).clamp(1, 100);
    let model = data
        .get(6..)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .unwrap_or_default();

    let mut props: Props = HashMap::new();
    props.insert("PowerSupply".into(), OwnedVariant::from(power_supply));
    props.insert("Type".into(), OwnedVariant::from(dev_type));
    props.insert("Percentage".into(), OwnedVariant::from(pct));
    props.insert("State".into(), OwnedVariant::from(state));
    props.insert("WarningLevel".into(), OwnedVariant::from(warning));
    if let Ok(v) = OwnedVariant::try_from(zbus::Variant::from(model.as_str())) {
        props.insert("Model".into(), v);
    }
    parse_upower_device_props(&props, low_pct)
}
