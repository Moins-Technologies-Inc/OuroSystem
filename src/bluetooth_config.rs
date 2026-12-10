//! Bluetooth backend configuration schema (`[system.bluetooth]`, `CORE-012b` Slice 1).
//!
//! Base keys only in Slice 1 (`OuroSystem#14`); pairing-agent keys (`agent`,
//! `agent_capability`, `allow_legacy_pin`) are wired in `OuroSystem#19`.

use ouro_config::FieldErrorKind;

ouro_config::__if_schema_else! {
    [
        /// Configured discovery transport filter (`system.bluetooth.discovery.transport`).
        ///
        /// ```
        /// use ouro_system::BluetoothTransportConfig;
        ///
        /// assert_eq!(BluetoothTransportConfig::default(), BluetoothTransportConfig::Auto);
        /// assert_eq!(BluetoothTransportConfig::BrEdr.as_bluez_str(), "bredr");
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
        pub enum BluetoothTransportConfig {
            /// Both BR/EDR and LE (`"auto"`).
            #[default]
            Auto,
            /// Classic Bluetooth BR/EDR only (`"bredr"`).
            BrEdr,
            /// Bluetooth Low Energy only (`"le"`).
            Le,
        }
    ]
    [
        /// Configured discovery transport filter (`system.bluetooth.discovery.transport`).
        ///
        /// ```
        /// use ouro_system::BluetoothTransportConfig;
        ///
        /// assert_eq!(BluetoothTransportConfig::default(), BluetoothTransportConfig::Auto);
        /// assert_eq!(BluetoothTransportConfig::BrEdr.as_bluez_str(), "bredr");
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
        pub enum BluetoothTransportConfig {
            /// Both BR/EDR and LE (`"auto"`).
            #[default]
            Auto,
            /// Classic Bluetooth BR/EDR only (`"bredr"`).
            BrEdr,
            /// Bluetooth Low Energy only (`"le"`).
            Le,
        }
    ]
}

impl BluetoothTransportConfig {
    /// Return the BlueZ `SetDiscoveryFilter` `"Transport"` string value.
    #[must_use]
    pub const fn as_bluez_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::BrEdr => "bredr",
            Self::Le => "le",
        }
    }
}

ouro_config::non_secret_type!(BluetoothTransportConfig);

ouro_config::__if_schema_else! {
    [
        /// Discovery filter defaults (`[system.bluetooth.discovery]`).
        ///
        /// ```
        /// use ouro_system::{BluetoothDiscoveryConfig, BluetoothTransportConfig};
        ///
        /// let cfg = BluetoothDiscoveryConfig::default();
        /// assert_eq!(cfg.transport, BluetoothTransportConfig::Auto);
        /// assert_eq!(cfg.min_rssi, -90);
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
        pub struct BluetoothDiscoveryConfig {
            /// Default radio transport filter (`auto|bredr|le`).
            pub transport: BluetoothTransportConfig,
            /// Default minimum RSSI threshold in dBm (default `-90`).
            pub min_rssi: i16,
        }
    ]
    [
        /// Discovery filter defaults (`[system.bluetooth.discovery]`).
        ///
        /// ```
        /// use ouro_system::{BluetoothDiscoveryConfig, BluetoothTransportConfig};
        ///
        /// let cfg = BluetoothDiscoveryConfig::default();
        /// assert_eq!(cfg.transport, BluetoothTransportConfig::Auto);
        /// assert_eq!(cfg.min_rssi, -90);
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
        pub struct BluetoothDiscoveryConfig {
            /// Default radio transport filter (`auto|bredr|le`).
            pub transport: BluetoothTransportConfig,
            /// Default minimum RSSI threshold in dBm (default `-90`).
            pub min_rssi: i16,
        }
    ]
}

impl Default for BluetoothDiscoveryConfig {
    fn default() -> Self {
        Self {
            transport: BluetoothTransportConfig::Auto,
            min_rssi: -90,
        }
    }
}

ouro_config::non_secret_type!(BluetoothDiscoveryConfig);

fn check_discovery_config(cfg: &BluetoothDiscoveryConfig) -> Result<(), FieldErrorKind> {
    if !(-127..=0).contains(&cfg.min_rssi) {
        return Err(FieldErrorKind::OutOfRange {
            expected: "-127 <= min_rssi <= 0",
        });
    }
    Ok(())
}

ouro_config::section_type! {
    /// Bluetooth backend configuration (`[system.bluetooth]`, `CORE-012b` Slice 1).
    pub struct BluetoothConfig {
        /// Per-call deadline in milliseconds for `Connect`, `ConnectProfile`, and `Pair`.
        connect_timeout_ms: u32 = 20_000, range = 100..=120_000;
        /// Discovery filter defaults (`SetDiscoveryFilter`).
        discovery: BluetoothDiscoveryConfig = BluetoothDiscoveryConfig::default(), check = check_discovery_config;
        /// Whether to show address-only devices that have no human-readable name.
        show_unnamed: bool = false;
        /// Whether to set `Device1.Trusted = true` after successful pairing.
        trust_after_pair: bool = true;
        /// Connect/disconnect transitions per minute before emitting `BluetoothEvent::Unstable`.
        unstable_threshold_per_min: u8 = 4, range = 1..=60;
    }
}

impl BluetoothConfig {
    /// Override `connect_timeout_ms`, clamping to `100..=120_000`.
    ///
    /// ```
    /// use ouro_system::BluetoothConfig;
    ///
    /// let mut cfg = BluetoothConfig::default();
    /// cfg.set_connect_timeout_ms(500);
    /// assert_eq!(*cfg.connect_timeout_ms(), 500);
    /// ```
    pub fn set_connect_timeout_ms(&mut self, ms: u32) {
        self.connect_timeout_ms = ms.clamp(100, 120_000);
    }

    /// Override `unstable_threshold_per_min`, clamping to `1..=60`.
    ///
    /// ```
    /// use ouro_system::BluetoothConfig;
    ///
    /// let mut cfg = BluetoothConfig::default();
    /// cfg.set_unstable_threshold_per_min(6);
    /// assert_eq!(*cfg.unstable_threshold_per_min(), 6);
    /// ```
    pub fn set_unstable_threshold_per_min(&mut self, threshold: u8) {
        self.unstable_threshold_per_min = threshold.clamp(1, 60);
    }
}
