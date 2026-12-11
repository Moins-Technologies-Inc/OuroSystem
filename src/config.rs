//! Shared `[system]` configuration schema declared via `ouro_config::section!` (CORE-012, R6).

use ouro_runtime::AppKind;

pub use crate::bluetooth_config::{
    BluetoothConfig, BluetoothDiscoveryConfig, BluetoothTransportConfig,
};
use crate::error::SystemError;
pub use crate::power_config::{AcFallbackConfig, PlanSetterKind, PowerConfig};
pub use crate::services_config::{ServicesConfig, ServicesWatchMode};

ouro_config::__if_schema_else! {
    [
        /// How personal identifiers (SSIDs, MACs, usernames, titles) are logged (`system.log.identifiers`).
        ///
        /// `Plain` is refused in release builds and for [`AppKind::SystemDaemon`].
        ///
        /// ```
        /// use ouro_system::IdentifierLogMode;
        ///
        /// assert_eq!(IdentifierLogMode::default(), IdentifierLogMode::Hashed);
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
        pub enum IdentifierLogMode {
            /// Salted per-process hash of identifiers (default).
            #[default]
            Hashed,
            /// Replace identifiers with a static placeholder.
            Redacted,
            /// Emit plain identifiers (debug non-daemon builds only).
            Plain,
        }
    ]
    [
        /// How personal identifiers (SSIDs, MACs, usernames, titles) are logged (`system.log.identifiers`).
        ///
        /// `Plain` is refused in release builds and for [`AppKind::SystemDaemon`].
        ///
        /// ```
        /// use ouro_system::IdentifierLogMode;
        ///
        /// assert_eq!(IdentifierLogMode::default(), IdentifierLogMode::Hashed);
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
        pub enum IdentifierLogMode {
            /// Salted per-process hash of identifiers (default).
            #[default]
            Hashed,
            /// Replace identifiers with a static placeholder.
            Redacted,
            /// Emit plain identifiers (debug non-daemon builds only).
            Plain,
        }
    ]
}

ouro_config::non_secret_type!(IdentifierLogMode);

ouro_config::__if_schema_else! {
    [
        /// Stream child restart backoff range in milliseconds (`system.children.backoff_ms`).
        ///
        /// ```
        /// use ouro_system::BackoffRange;
        ///
        /// let range = BackoffRange::default();
        /// assert_eq!(range.min_ms, 1_000);
        /// assert_eq!(range.max_ms, 60_000);
        /// ```
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            serde::Serialize,
            serde::Deserialize,
            ouro_config::__private::schemars::JsonSchema,
        )]
        #[serde(default)]
        #[schemars(crate = "ouro_config::__private::schemars")]
        pub struct BackoffRange {
            /// Initial restart backoff delay in milliseconds.
            pub min_ms: u32,
            /// Maximum restart backoff delay in milliseconds.
            pub max_ms: u32,
        }
    ]
    [
        /// Stream child restart backoff range in milliseconds (`system.children.backoff_ms`).
        ///
        /// ```
        /// use ouro_system::BackoffRange;
        ///
        /// let range = BackoffRange::default();
        /// assert_eq!(range.min_ms, 1_000);
        /// assert_eq!(range.max_ms, 60_000);
        /// ```
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            serde::Serialize,
            serde::Deserialize,
        )]
        #[serde(default)]
        pub struct BackoffRange {
            /// Initial restart backoff delay in milliseconds.
            pub min_ms: u32,
            /// Maximum restart backoff delay in milliseconds.
            pub max_ms: u32,
        }
    ]
}

impl Default for BackoffRange {
    fn default() -> Self {
        Self {
            min_ms: 1_000,
            max_ms: 60_000,
        }
    }
}

ouro_config::non_secret_type!(BackoffRange);

/// Validate an [`IdentifierLogMode`] for the current build mode and [`AppKind`].
///
/// `IdentifierLogMode::Plain` is refused when `is_release` is `true` or when `kind` is
/// [`AppKind::SystemDaemon`].
///
/// ```
/// use ouro_runtime::AppKind;
/// use ouro_system::{IdentifierLogMode, validate_identifier_log_mode};
///
/// assert!(validate_identifier_log_mode(IdentifierLogMode::Plain, true, AppKind::Cli).is_err());
/// assert!(validate_identifier_log_mode(IdentifierLogMode::Hashed, true, AppKind::SystemDaemon).is_ok());
/// ```
pub fn validate_identifier_log_mode(
    mode: IdentifierLogMode,
    is_release: bool,
    kind: AppKind,
) -> Result<(), SystemError> {
    if mode == IdentifierLogMode::Plain && (is_release || kind == AppKind::SystemDaemon) {
        return Err(SystemError::Invalid {
            what: "system.log",
            field: "identifiers",
        });
    }
    Ok(())
}

fn check_identifiers(mode: &IdentifierLogMode) -> Result<(), ouro_config::FieldErrorKind> {
    if *mode == IdentifierLogMode::Plain && !cfg!(debug_assertions) {
        return Err(ouro_config::FieldErrorKind::Custom(
            "plain identifier logging is refused in release builds".into(),
        ));
    }
    Ok(())
}

fn check_activation_allowed(names: &[String]) -> Result<(), ouro_config::FieldErrorKind> {
    for name in names {
        if name == "org.freedesktop.UPower.PowerProfiles" || name == "net.hadess.PowerProfiles" {
            return Err(ouro_config::FieldErrorKind::Custom(
                "power-profiles-daemon must never be in system.activation.allowed".into(),
            ));
        }
    }
    Ok(())
}

fn check_backoff_range(range: &BackoffRange) -> Result<(), ouro_config::FieldErrorKind> {
    if range.min_ms < 100 || range.min_ms > range.max_ms || range.max_ms > 600_000 {
        return Err(ouro_config::FieldErrorKind::OutOfRange {
            expected: "100 <= min_ms <= max_ms <= 600000",
        });
    }
    Ok(())
}

/// Default list of compiled-in backend names for `system.backends`.
#[must_use]
pub fn default_compiled_backends() -> Vec<String> {
    const COMPILED: &[&str] = &[
        #[cfg(feature = "network")]
        "network",
        #[cfg(feature = "bluetooth")]
        "bluetooth",
        #[cfg(feature = "audio")]
        "audio",
        #[cfg(feature = "media")]
        "media",
        #[cfg(feature = "power")]
        "power",
        #[cfg(feature = "session")]
        "session",
        #[cfg(feature = "services")]
        "services",
        #[cfg(feature = "display")]
        "display",
        #[cfg(feature = "printers")]
        "printers",
        #[cfg(feature = "snapshots")]
        "snapshots",
    ];
    COMPILED.iter().map(|&name| name.to_owned()).collect()
}

fn default_activation_allowed() -> Vec<String> {
    vec![
        "org.opensuse.Snapper".to_owned(),
        "org.opensuse.CupsPkHelper.Mechanism".to_owned(),
        "org.freedesktop.hostname1".to_owned(),
    ]
}

ouro_config::section_type! {
    /// Explicit D-Bus activation allow-list (`[system.activation]`).
    pub struct ActivationConfig {
        /// Well-known bus names allowed for explicit `System::activate` (never ppd).
        allowed: Vec<String> = default_activation_allowed(), check = check_activation_allowed;
    }
}

ouro_config::section_type! {
    /// Event hub and subscription coalescing settings (`[system.events]`).
    pub struct EventsConfig {
        /// Maximum distinct coalesced keys per subscription before `Event::Resync`.
        queue_capacity: u16 = 256, range = 16..=65_535;
    }
}

ouro_config::section_type! {
    /// Bounded one-shot CLI runner settings (`[system.exec]`).
    pub struct ExecConfig {
        /// Timeout in milliseconds for one-shot CLI calls.
        timeout_ms: u32 = 3_000, range = 100..=60_000;
        /// Maximum captured stdout/stderr bytes per one-shot CLI call.
        max_output_bytes: u32 = 65_536, range = 1_024..=16_777_216;
    }
}

ouro_config::section_type! {
    /// Varlink client bounds (`[system.varlink]`, S3).
    pub struct VarlinkConfig {
        /// Per-call read, write, and overall deadline in milliseconds.
        timeout_ms: u32 = 3_000, range = 100..=60_000;
        /// Maximum reply size in bytes per Varlink message.
        max_reply_bytes: u32 = 65_536, range = 1_024..=16_777_216;
    }
}

ouro_config::section_type! {
    /// Untrusted text sanitisation bounds (`[system.limits]`).
    pub struct LimitsConfig {
        /// Maximum character count for untrusted strings at the trust boundary.
        max_text_chars: u16 = 256, range = 32..=4_096;
    }
}

ouro_config::section_type! {
    /// Privacy-preserving identifier logging policy (`[system.log]`).
    pub struct SystemLogConfig {
        /// How personal identifiers are formatted in logs (`plain` refused in release and `SystemDaemon`).
        identifiers: IdentifierLogMode = IdentifierLogMode::Hashed, check = check_identifiers;
    }
}

ouro_config::section_type! {
    /// Idempotent read retry policy (`[system.retry]`, Q3, E15).
    pub struct RetryConfig {
        /// Number of retries for idempotent reads on `Timeout`/`ServiceUnknown`.
        reads: u8 = 1, range = 0..=5;
    }
}

ouro_config::section_type! {
    /// Long-lived stream child restart limits (`[system.children]`).
    pub struct ChildrenConfig {
        /// Maximum stream child restarts per minute before reporting `Absent`.
        max_restarts_per_min: u8 = 5, range = 0..=60;
        /// Stream child restart backoff bounds in milliseconds.
        backoff_ms: BackoffRange = BackoffRange::default(), check = check_backoff_range;
    }
}

ouro_config::section! {
    /// Shared `ouro-system` configuration (`[system]` section, CORE-012).
    ///
    /// ```
    /// use ouro_system::SystemConfig;
    ///
    /// let cfg = SystemConfig::default();
    /// assert_eq!(*cfg.events().queue_capacity(), 256);
    /// assert_eq!(*cfg.retry().reads(), 1);
    /// ```
    pub struct SystemConfig in "system" (version = 1) {
        /// Enabled backend names (defaults to all compiled-in backends).
        backends: Vec<String> = default_compiled_backends(), reload = restart;
        /// Explicit D-Bus activation allow-list.
        activation: ActivationConfig = ActivationConfig::default(), reload = hot;
        /// Event hub coalescing capacity.
        events: EventsConfig = EventsConfig::default(), reload = restart;
        /// Bounded one-shot CLI runner limits.
        exec: ExecConfig = ExecConfig::default(), reload = hot;
        /// Varlink client timeout and reply bounds.
        varlink: VarlinkConfig = VarlinkConfig::default(), reload = hot;
        /// Untrusted text sanitisation bounds.
        limits: LimitsConfig = LimitsConfig::default(), reload = hot;
        /// Personal identifier logging policy.
        log: SystemLogConfig = SystemLogConfig::default(), reload = hot;
        /// Idempotent read retry count.
        retry: RetryConfig = RetryConfig::default(), reload = hot;
        /// Long-lived stream child restart policy.
        children: ChildrenConfig = ChildrenConfig::default(), reload = hot;
        /// Power backend configuration (`CORE-012e`).
        power: PowerConfig = PowerConfig::default(), reload = hot;
        /// Bluetooth backend configuration (`CORE-012b`).
        bluetooth: BluetoothConfig = BluetoothConfig::default(), reload = hot;
        /// Services backend configuration (`CORE-012g`).
        services: ServicesConfig = ServicesConfig::default(), reload = hot;
    }
}

impl SystemConfig {
    /// Mutably borrow `[system.bluetooth]` configuration (primarily for tests and overrides).
    #[must_use]
    pub fn bluetooth_mut(&mut self) -> &mut BluetoothConfig {
        &mut self.bluetooth
    }

    /// Mutably borrow `[system.services]` configuration (primarily for tests and overrides).
    #[must_use]
    pub fn services_mut(&mut self) -> &mut ServicesConfig {
        &mut self.services
    }

    /// Validate runtime-context rules for the given [`AppKind`] (including refusing
    /// `system.log.identifiers = "plain"` in release builds and for [`AppKind::SystemDaemon`]).
    ///
    /// ```
    /// use ouro_runtime::AppKind;
    /// use ouro_system::SystemConfig;
    ///
    /// let cfg = SystemConfig::default();
    /// assert!(cfg.validate_for_app(AppKind::SystemDaemon).is_ok());
    /// ```
    pub fn validate_for_app(&self, kind: AppKind) -> Result<(), SystemError> {
        validate_identifier_log_mode(*self.log().identifiers(), !cfg!(debug_assertions), kind)
    }
}
