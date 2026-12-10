//! Power backend configuration schema (`[system.power]`, `CORE-012e`).

use std::collections::BTreeMap;

use ouro_config::FieldErrorKind;

/// Valid normalised plan names accepted in `[system.power.plan_map]` and
/// `[system.power.ac_fallback]`.
const VALID_PLAN_NAMES: &[&str] = &["performance", "balanced", "power_saver"];

/// Valid source names accepted in `system.power.plan_sources` (order is fixed by CORE-002).
const VALID_PLAN_SOURCES: &[&str] = &["ppd", "platform_profile", "upower_ac"];

/// Valid power action names accepted in `system.power.actions`.
const VALID_POWER_ACTIONS: &[&str] = &[
    "suspend",
    "hibernate",
    "hybrid_sleep",
    "suspend_then_hibernate",
    "sleep",
    "power_off",
    "reboot",
];

ouro_config::__if_schema_else! {
    [
        /// Configured plan setter strategy (`system.power.plan_setter`).
        ///
        /// ```
        /// use ouro_system::PlanSetterKind;
        ///
        /// assert_eq!(PlanSetterKind::default(), PlanSetterKind::Auto);
        /// ```
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            Default,
            serde::Serialize,
            serde::Deserialize,
            ouro_config::__private::schemars::JsonSchema,
        )]
        #[serde(rename_all = "lowercase")]
        #[schemars(crate = "ouro_config::__private::schemars")]
        pub enum PlanSetterKind {
            /// Select `ppd` if owned, else `privileged` (when compiled with feature `privileged`
            /// and activatable), else `none`. Never selects `helper`.
            #[default]
            Auto,
            /// `power-profiles-daemon` `ActiveProfile` property setter (`NO_AUTO_START`).
            Ppd,
            /// Legacy `pkexec` helper (`Risky`; always refuses with `SeparatePathRequired`).
            Helper,
            /// `CORE-009` `power-plan` recipe via `ouro-privileged` (requires `confirm`/`privileged`).
            Privileged,
            /// Read-only mode; plan switching disabled.
            None,
        }
    ]
    [
        /// Configured plan setter strategy (`system.power.plan_setter`).
        ///
        /// ```
        /// use ouro_system::PlanSetterKind;
        ///
        /// assert_eq!(PlanSetterKind::default(), PlanSetterKind::Auto);
        /// ```
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            Default,
            serde::Serialize,
            serde::Deserialize,
        )]
        #[serde(rename_all = "lowercase")]
        pub enum PlanSetterKind {
            /// Select `ppd` if owned, else `privileged` (when compiled with feature `privileged`
            /// and activatable), else `none`. Never selects `helper`.
            #[default]
            Auto,
            /// `power-profiles-daemon` `ActiveProfile` property setter (`NO_AUTO_START`).
            Ppd,
            /// Legacy `pkexec` helper (`Risky`; always refuses with `SeparatePathRequired`).
            Helper,
            /// `CORE-009` `power-plan` recipe via `ouro-privileged` (requires `confirm`/`privileged`).
            Privileged,
            /// Read-only mode; plan switching disabled.
            None,
        }
    ]
}

ouro_config::non_secret_type!(PlanSetterKind);

ouro_config::__if_schema_else! {
    [
        /// Plan mapping used by the `UPowerAc` fallback (`system.power.ac_fallback`).
        ///
        /// ```
        /// use ouro_system::AcFallbackConfig;
        ///
        /// let cfg = AcFallbackConfig::default();
        /// assert_eq!(cfg.ac, "performance");
        /// assert_eq!(cfg.battery, "balanced");
        /// ```
        #[derive(
            Debug,
            Clone,
            PartialEq,
            Eq,
            serde::Serialize,
            serde::Deserialize,
            ouro_config::__private::schemars::JsonSchema,
        )]
        #[serde(default)]
        #[schemars(crate = "ouro_config::__private::schemars")]
        pub struct AcFallbackConfig {
            /// Plan reported when on AC power (default `"performance"`).
            pub ac: String,
            /// Plan reported when on battery power (default `"balanced"`).
            pub battery: String,
        }
    ]
    [
        /// Plan mapping used by the `UPowerAc` fallback (`system.power.ac_fallback`).
        ///
        /// ```
        /// use ouro_system::AcFallbackConfig;
        ///
        /// let cfg = AcFallbackConfig::default();
        /// assert_eq!(cfg.ac, "performance");
        /// assert_eq!(cfg.battery, "balanced");
        /// ```
        #[derive(
            Debug,
            Clone,
            PartialEq,
            Eq,
            serde::Serialize,
            serde::Deserialize,
        )]
        #[serde(default)]
        pub struct AcFallbackConfig {
            /// Plan reported when on AC power (default `"performance"`).
            pub ac: String,
            /// Plan reported when on battery power (default `"balanced"`).
            pub battery: String,
        }
    ]
}

impl Default for AcFallbackConfig {
    fn default() -> Self {
        Self {
            ac: "performance".to_owned(),
            battery: "balanced".to_owned(),
        }
    }
}

ouro_config::non_secret_type!(AcFallbackConfig);

fn default_plan_sources() -> Vec<String> {
    VALID_PLAN_SOURCES.iter().map(|&s| s.to_owned()).collect()
}

fn default_platform_profile_path() -> String {
    "/sys/firmware/acpi/platform_profile".to_owned()
}

fn default_helper_path() -> String {
    "$HOME/.local/bin/laptop-power-control".to_owned()
}

fn default_power_actions() -> Vec<String> {
    VALID_POWER_ACTIONS.iter().map(|&s| s.to_owned()).collect()
}

fn check_plan_sources(sources: &[String]) -> Result<(), FieldErrorKind> {
    for src in sources {
        if !VALID_PLAN_SOURCES.contains(&src.as_str()) {
            return Err(FieldErrorKind::Custom(
                "unknown entry in system.power.plan_sources (expected ppd, platform_profile, or upower_ac)".into(),
            ));
        }
    }
    Ok(())
}

fn check_plan_map(map: &BTreeMap<String, String>) -> Result<(), FieldErrorKind> {
    for val in map.values() {
        if !VALID_PLAN_NAMES.contains(&val.as_str()) {
            return Err(FieldErrorKind::Custom(
                "invalid plan value in system.power.plan_map (expected performance, balanced, or power_saver)".into(),
            ));
        }
    }
    Ok(())
}

fn check_ac_fallback(cfg: &AcFallbackConfig) -> Result<(), FieldErrorKind> {
    if !VALID_PLAN_NAMES.contains(&cfg.ac.as_str())
        || !VALID_PLAN_NAMES.contains(&cfg.battery.as_str())
    {
        return Err(FieldErrorKind::Custom(
            "invalid plan value in system.power.ac_fallback (expected performance, balanced, or power_saver)".into(),
        ));
    }
    Ok(())
}

fn check_power_actions(actions: &[String]) -> Result<(), FieldErrorKind> {
    for act in actions {
        if !VALID_POWER_ACTIONS.contains(&act.as_str()) {
            return Err(FieldErrorKind::Custom(
                "unknown action in system.power.actions".into(),
            ));
        }
    }
    Ok(())
}

ouro_config::section_type! {
    /// Power backend configuration (`[system.power]`, `CORE-012e`).
    pub struct PowerConfig {
        /// Enabled plan sources (remove entries only; detection order is fixed by CORE-002).
        plan_sources: Vec<String> = default_plan_sources(), check = check_plan_sources;
        /// Path to the ACPI `platform_profile` sysfs attribute.
        platform_profile_path: String = default_platform_profile_path();
        /// Optional overrides mapping raw plan strings (including `custom`) to normalised plans.
        plan_map: BTreeMap<String, String> = BTreeMap::new(), check = check_plan_map;
        /// Plan mapping for the UPower AC/battery fallback.
        ac_fallback: AcFallbackConfig = AcFallbackConfig::default(), check = check_ac_fallback;
        /// Configured power-plan setter strategy.
        plan_setter: PlanSetterKind = PlanSetterKind::Auto;
        /// Legacy helper path (resolved to absolute at load and logged once at info).
        helper: String = default_helper_path();
        /// Maximum identical `POLLPRI` wakeups per second before degrading the watcher.
        pollpri_spin_per_s: u16 = 100, range = 1..=10_000;
        /// Whether to include UPower non-system peripheral batteries in snapshots.
        show_peripherals: bool = true;
        /// System battery percentage threshold that emits `PowerEvent::Low`.
        low_battery_percent: u8 = 15, range = 1..=100;
        /// Power actions UIs may offer through `logind`.
        actions: Vec<String> = default_power_actions(), check = check_power_actions;
    }
}
