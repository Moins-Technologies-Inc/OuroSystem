//! Services backend configuration schema (`[system.services]`, `CORE-012g` Slice 1).

use ouro_config::FieldErrorKind;

const VALID_UNIT_TYPES: &[&str] = &[
    "service", "socket", "timer", "target", "path", "mount", "scope", "slice",
];

const VALID_SCOPES: &[&str] = &["user", "system"];

ouro_config::__if_schema_else! {
    [
        /// Signal watch mode for the systemd services backend (`system.services.watch_mode`).
        ///
        /// ```
        /// use ouro_system::ServicesWatchMode;
        ///
        /// assert_eq!(ServicesWatchMode::default(), ServicesWatchMode::List);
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
        pub enum ServicesWatchMode {
            /// Per-unit match rules only (default, minimal broker delivery).
            #[default]
            List,
            /// Namespace `/org/freedesktop/systemd1/unit` + `UnitNew`/`UnitRemoved` (management page open).
            All,
        }
    ]
    [
        /// Signal watch mode for the systemd services backend (`system.services.watch_mode`).
        ///
        /// ```
        /// use ouro_system::ServicesWatchMode;
        ///
        /// assert_eq!(ServicesWatchMode::default(), ServicesWatchMode::List);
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
        pub enum ServicesWatchMode {
            /// Per-unit match rules only (default, minimal broker delivery).
            #[default]
            List,
            /// Namespace `/org/freedesktop/systemd1/unit` + `UnitNew`/`UnitRemoved` (management page open).
            All,
        }
    ]
}

ouro_config::non_secret_type!(ServicesWatchMode);

fn default_unit_types() -> Vec<String> {
    vec!["service".to_owned()]
}

fn default_scopes_mutable() -> Vec<String> {
    vec!["user".to_owned(), "system".to_owned()]
}

fn default_protected_units() -> Vec<String> {
    vec![
        "dbus*.service".to_owned(),
        "systemd-*.service".to_owned(),
        "systemd-logind.service".to_owned(),
        "polkit.service".to_owned(),
        "sddm.service".to_owned(),
        "display-manager.service".to_owned(),
        "NetworkManager.service".to_owned(),
        "bluetooth.service".to_owned(),
        "user@*.service".to_owned(),
        "ouro-privileged.service".to_owned(),
    ]
}

fn check_unit_types(types: &[String]) -> Result<(), FieldErrorKind> {
    if types.is_empty() {
        return Err(FieldErrorKind::Custom(
            "system.services.unit_types must not be empty".into(),
        ));
    }
    for t in types {
        if !VALID_UNIT_TYPES.contains(&t.as_str()) {
            return Err(FieldErrorKind::Custom(
                "unknown unit type in system.services.unit_types".into(),
            ));
        }
    }
    Ok(())
}

fn check_scopes_mutable(scopes: &[String]) -> Result<(), FieldErrorKind> {
    for s in scopes {
        if !VALID_SCOPES.contains(&s.as_str()) {
            return Err(FieldErrorKind::Custom(
                "unknown scope in system.services.scopes_mutable".into(),
            ));
        }
    }
    Ok(())
}

ouro_config::section_type! {
    /// systemd services backend configuration (`[system.services]`, `CORE-012g`).
    ///
    /// ```
    /// use ouro_system::{ServicesConfig, ServicesWatchMode};
    ///
    /// let cfg = ServicesConfig::default();
    /// assert_eq!(*cfg.job_timeout_ms(), 90_000);
    /// assert_eq!(*cfg.watch_mode(), ServicesWatchMode::List);
    /// assert_eq!(*cfg.max_units(), 2_048);
    /// ```
    pub struct ServicesConfig {
        /// Allowed unit types queried by default (`["service"]`).
        unit_types: Vec<String> = default_unit_types(), check = check_unit_types;
        /// Scopes permitted for mutating actions (`["user", "system"]`).
        scopes_mutable: Vec<String> = default_scopes_mutable(), check = check_scopes_mutable;
        /// Unit name globs refused for stop/restart/try-restart/disable without `Force::Protected`.
        protected: Vec<String> = default_protected_units();
        /// Default job completion deadline in milliseconds (`90000`).
        job_timeout_ms: u32 = 90_000, range = 100..=600_000;
        /// Whether `Reload` runs after `EnableUnitFilesWithFlags` / `DisableUnitFilesWithFlags`.
        reload_after_enablement: bool = true;
        /// Signal watch mode (`list` per-unit vs `all` namespace).
        watch_mode: ServicesWatchMode = ServicesWatchMode::List;
        /// Maximum units returned by `list` before truncating and marking `Degraded`.
        max_units: u16 = 2_048, range = 1..=65_535;
    }
}

impl ServicesConfig {
    /// Override `watch_mode` (primarily for tests and management-page overrides).
    ///
    /// ```
    /// use ouro_system::{ServicesConfig, ServicesWatchMode};
    ///
    /// let mut cfg = ServicesConfig::default();
    /// cfg.set_watch_mode(ServicesWatchMode::All);
    /// assert_eq!(*cfg.watch_mode(), ServicesWatchMode::All);
    /// ```
    pub fn set_watch_mode(&mut self, mode: ServicesWatchMode) {
        self.watch_mode = mode;
    }

    /// Override `reload_after_enablement`.
    ///
    /// ```
    /// use ouro_system::ServicesConfig;
    ///
    /// let mut cfg = ServicesConfig::default();
    /// cfg.set_reload_after_enablement(false);
    /// assert!(!*cfg.reload_after_enablement());
    /// ```
    pub fn set_reload_after_enablement(&mut self, reload: bool) {
        self.reload_after_enablement = reload;
    }

    /// Override `max_units`, clamping to `1..=65_535`.
    ///
    /// ```
    /// use ouro_system::ServicesConfig;
    ///
    /// let mut cfg = ServicesConfig::default();
    /// cfg.set_max_units(64);
    /// assert_eq!(*cfg.max_units(), 64);
    /// ```
    pub fn set_max_units(&mut self, max_units: u16) {
        self.max_units = max_units.max(1);
    }

    /// Override `job_timeout_ms`, clamping to `100..=600_000`.
    ///
    /// ```
    /// use ouro_system::ServicesConfig;
    ///
    /// let mut cfg = ServicesConfig::default();
    /// cfg.set_job_timeout_ms(5_000);
    /// assert_eq!(*cfg.job_timeout_ms(), 5_000);
    /// ```
    pub fn set_job_timeout_ms(&mut self, ms: u32) {
        self.job_timeout_ms = ms.clamp(100, 600_000);
    }

    /// Override `protected` unit glob list.
    ///
    /// ```
    /// use ouro_system::ServicesConfig;
    ///
    /// let mut cfg = ServicesConfig::default();
    /// cfg.set_protected(vec!["critical.service".to_owned()]);
    /// assert_eq!(cfg.protected(), &["critical.service".to_owned()]);
    /// ```
    pub fn set_protected(&mut self, patterns: Vec<String>) {
        self.protected = patterns;
    }

    /// Override `unit_types`.
    ///
    /// ```
    /// use ouro_system::ServicesConfig;
    ///
    /// let mut cfg = ServicesConfig::default();
    /// cfg.set_unit_types(vec!["service".to_owned(), "timer".to_owned()]);
    /// assert_eq!(cfg.unit_types().len(), 2);
    /// ```
    pub fn set_unit_types(&mut self, types: Vec<String>) {
        if check_unit_types(&types).is_ok() {
            self.unit_types = types;
        }
    }
}
