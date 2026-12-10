//! R18 power-plan normalisation (`CORE-012e`, `INTERFACES.md` row `PowerPlan`).
//!
//! Normalises raw strings from `power-profiles-daemon`, ACPI `platform_profile` (all 8 kernel
//! names from `drivers/acpi/platform_profile.c`), and the UPower AC/battery fallback. `custom`
//! and unknown strings map to `plan: None` while keeping the bounded raw string and logging a
//! warning at most once per distinct raw value.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use crate::power::{PlanReading, PlanSourceKind, PowerPlan};
use crate::power_config::AcFallbackConfig;

/// Maximum raw plan string length in bytes (`CORE-012e`).
pub const MAX_RAW_PLAN_BYTES: usize = 32;

/// Maximum distinct unknown raw values tracked by the warn-once set (bounds memory).
const MAX_WARNED_RAW_VALUES: usize = 256;

/// Parse a normalised plan config string (`"performance"`, `"balanced"`, `"power_saver"`).
///
/// ```
/// use ouro_system::power::{PowerPlan, parse_plan_name};
///
/// assert_eq!(parse_plan_name("performance"), Some(PowerPlan::Performance));
/// assert_eq!(parse_plan_name("balanced"), Some(PowerPlan::Balanced));
/// assert_eq!(parse_plan_name("power_saver"), Some(PowerPlan::PowerSaver));
/// assert_eq!(parse_plan_name("unknown"), None);
/// ```
#[must_use]
pub fn parse_plan_name(name: &str) -> Option<PowerPlan> {
    match name.trim() {
        "performance" => Some(PowerPlan::Performance),
        "balanced" => Some(PowerPlan::Balanced),
        "power_saver" | "power-saver" => Some(PowerPlan::PowerSaver),
        _ => None,
    }
}

/// Truncate `s` to at most `max_bytes` on a valid UTF-8 character boundary.
#[must_use]
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or("")
}

/// Parse raw bytes read from `/sys/firmware/acpi/platform_profile` into a trimmed, bounded
/// (<= 32 bytes) non-empty UTF-8 string.
///
/// Control characters (including NUL) and leading/trailing whitespace are stripped safely.
///
/// ```
/// use ouro_system::power::parse_platform_profile_bytes;
///
/// assert_eq!(parse_platform_profile_bytes(b"balanced\n").as_deref(), Some("balanced"));
/// assert_eq!(parse_platform_profile_bytes(b"  \0\n"), None);
/// ```
#[must_use]
pub fn parse_platform_profile_bytes(bytes: &[u8]) -> Option<Box<str>> {
    let lossy = String::from_utf8_lossy(bytes);
    let cleaned: String = lossy.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded = truncate_utf8_bytes(trimmed, MAX_RAW_PLAN_BYTES);
    if bounded.is_empty() {
        None
    } else {
        Some(bounded.into())
    }
}

/// Stateful R18 plan normaliser supporting `system.power.plan_map` overrides, `ac_fallback`,
/// and warn-once tracking per distinct unknown/unmapped raw string.
///
/// ```
/// use std::collections::BTreeMap;
/// use ouro_system::AcFallbackConfig;
/// use ouro_system::power::{PlanNormaliser, PlanSourceKind, PowerPlan};
///
/// let norm = PlanNormaliser::new(BTreeMap::new(), AcFallbackConfig::default());
/// let r = norm.normalise(PlanSourceKind::PlatformProfile, "max-power");
/// assert_eq!(r.plan, Some(PowerPlan::Performance));
/// assert_eq!(r.raw.as_ref(), "max-power");
/// ```
#[derive(Debug)]
pub struct PlanNormaliser {
    plan_map: BTreeMap<String, PowerPlan>,
    ac_plan: Option<PowerPlan>,
    battery_plan: Option<PowerPlan>,
    warned_raws: Mutex<HashSet<Box<str>>>,
}

impl PlanNormaliser {
    /// Build a normaliser from `system.power.plan_map` and `system.power.ac_fallback`.
    #[must_use]
    pub fn new(plan_map: BTreeMap<String, String>, ac_fallback: AcFallbackConfig) -> Self {
        let mut parsed_map = BTreeMap::new();
        for (raw, target) in plan_map {
            if let Some(plan) = parse_plan_name(&target) {
                parsed_map.insert(raw, plan);
            }
        }
        Self {
            plan_map: parsed_map,
            ac_plan: parse_plan_name(&ac_fallback.ac),
            battery_plan: parse_plan_name(&ac_fallback.battery),
            warned_raws: Mutex::new(HashSet::new()),
        }
    }

    /// Normalise `raw` reported by `source` into a [`PlanReading`] (R18).
    ///
    /// Explicit `system.power.plan_map` overrides take precedence over the built-in table.
    /// Unmapped values (including kernel `custom` when unmapped) return `plan: None`, preserve
    /// the trimmed bounded raw value, and emit a `warn!` log once per distinct raw string.
    #[must_use]
    pub fn normalise(&self, source: PlanSourceKind, raw: &str) -> PlanReading {
        let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
        let trimmed = truncate_utf8_bytes(cleaned.trim(), MAX_RAW_PLAN_BYTES);

        let plan = if let Some(&override_plan) = self.plan_map.get(trimmed) {
            Some(override_plan)
        } else {
            match source {
                PlanSourceKind::PowerProfilesDaemon => match trimmed {
                    "power-saver" => Some(PowerPlan::PowerSaver),
                    "balanced" => Some(PowerPlan::Balanced),
                    "performance" => Some(PowerPlan::Performance),
                    _ => None,
                },
                PlanSourceKind::PlatformProfile => match trimmed {
                    "low-power" | "cool" | "quiet" => Some(PowerPlan::PowerSaver),
                    "balanced" => Some(PowerPlan::Balanced),
                    "balanced-performance" | "performance" | "max-power" => {
                        Some(PowerPlan::Performance)
                    }
                    _ => None,
                },
                PlanSourceKind::UPowerAc => match trimmed {
                    "ac" => self.ac_plan,
                    "battery" => self.battery_plan,
                    _ => None,
                },
            }
        };

        if plan.is_none() {
            self.warn_once(source, trimmed);
        }

        PlanReading {
            plan,
            raw: trimmed.into(),
            source,
        }
    }

    fn warn_once(&self, source: PlanSourceKind, raw: &str) {
        let mut guard = self
            .warned_raws
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.contains(raw) {
            return;
        }
        if guard.len() < MAX_WARNED_RAW_VALUES {
            guard.insert(raw.into());
        }
        drop(guard);
        tracing::warn!(
            target: "ouro_system",
            source = ?source,
            raw,
            "unmapped power plan value; reporting plan = None (R18)"
        );
    }
}
