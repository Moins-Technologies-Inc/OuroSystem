//! Declarative `traits!` registry contract exported for `ouro-test` fake coverage (CORE-012, CORE-011).

/// Metadata for one public backend trait exported by `ouro-system`.
///
/// The shape (`name`, `module`, `feature`, all `&'static str`) is owned by CORE-011
/// (`INTERFACES.md`) and consumed by `ouro_test::fakes::ALL` coverage checks.
///
/// ```
/// use ouro_system::TraitInfo;
///
/// let info = TraitInfo {
///     name: "Network",
///     module: "network",
///     feature: "network",
/// };
/// assert_eq!(info.name, "Network");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TraitInfo {
    /// Unqualified Rust trait name (for example `"Network"`).
    pub name: &'static str,
    /// Backend module name under `ouro_system` (for example `"network"`).
    pub module: &'static str,
    /// Cargo feature that compiles this trait (for example `"network"` or `"mullvad"`).
    pub feature: &'static str,
}

macro_rules! define_feature_gate {
    ($d:tt, $macro_name:ident, $feat:literal) => {
        #[cfg(feature = $feat)]
        #[doc(hidden)]
        #[macro_export]
        macro_rules! $macro_name {
                    (
                        $d callback:ident;
                        [ $d($d acc:tt)* ];
                        [ $d entry_mod:ident :: $d entry_name:ident => $d entry_feat:literal ]
                        $d($d rest:tt)*
                    ) => {
                        $d crate::__for_each_trait_acc!(
                            $d callback;
                            [ $d($d acc)* $d entry_mod :: $d entry_name => $d entry_feat, ];
                            $d($d rest)*
                        )
                    };
                }

        #[cfg(not(feature = $feat))]
        #[doc(hidden)]
        #[macro_export]
        macro_rules! $macro_name {
                    (
                        $d callback:ident;
                        [ $d($d acc:tt)* ];
                        [ $d entry_mod:ident :: $d entry_name:ident => $d entry_feat:literal ]
                        $d($d rest:tt)*
                    ) => {
                        $d crate::__for_each_trait_acc!(
                            $d callback;
                            [ $d($d acc)* ];
                            $d($d rest)*
                        )
                    };
                }
    };
}

define_feature_gate!($, __gate_network, "network");
define_feature_gate!($, __gate_mullvad, "mullvad");
define_feature_gate!($, __gate_bluetooth, "bluetooth");
define_feature_gate!($, __gate_audio, "audio");
define_feature_gate!($, __gate_media, "media");
define_feature_gate!($, __gate_power, "power");
define_feature_gate!($, __gate_session, "session");
define_feature_gate!($, __gate_services, "services");
define_feature_gate!($, __gate_display, "display");
define_feature_gate!($, __gate_printers, "printers");
define_feature_gate!($, __gate_snapshots, "snapshots");

macro_rules! define_all_feature_gate {
    ($d:tt, $macro_name:ident, $feat_a:literal, $feat_b:literal) => {
        #[cfg(all(feature = $feat_a, feature = $feat_b))]
        #[doc(hidden)]
        #[macro_export]
        macro_rules! $macro_name {
                    (
                        $d callback:ident;
                        [ $d($d acc:tt)* ];
                        [ $d entry_mod:ident :: $d entry_name:ident => $d entry_feat:literal ]
                        $d($d rest:tt)*
                    ) => {
                        $d crate::__for_each_trait_acc!(
                            $d callback;
                            [ $d($d acc)* $d entry_mod :: $d entry_name => $d entry_feat, ];
                            $d($d rest)*
                        )
                    };
                }

        #[cfg(not(all(feature = $feat_a, feature = $feat_b)))]
        #[doc(hidden)]
        #[macro_export]
        macro_rules! $macro_name {
                    (
                        $d callback:ident;
                        [ $d($d acc:tt)* ];
                        [ $d entry_mod:ident :: $d entry_name:ident => $d entry_feat:literal ]
                        $d($d rest:tt)*
                    ) => {
                        $d crate::__for_each_trait_acc!(
                            $d callback;
                            [ $d($d acc)* ];
                            $d($d rest)*
                        )
                    };
                }
    };
}

define_all_feature_gate!($, __gate_network_confirm, "network", "confirm");
define_all_feature_gate!($, __gate_power_confirm, "power", "confirm");
define_all_feature_gate!($, __gate_services_confirm, "services", "confirm");
define_all_feature_gate!($, __gate_printers_confirm, "printers", "confirm");
define_all_feature_gate!($, __gate_snapshots_confirm, "snapshots", "confirm");

/// Declare the single authoritative registry of public `ouro-system` backend traits.
///
/// Generates `pub const TRAITS: &[TraitInfo]` and the `for_each_trait!` callback macro
/// for `ouro-test`'s `fakes!` coverage check.
///
/// ```
/// assert!(ouro_system::TRAITS.iter().all(|t| !t.name.is_empty()));
/// ```
#[macro_export]
macro_rules! traits {
    (
        $(
            #[cfg($cfg_meta:meta)]
            $gate:ident : $module:ident :: $name:ident => $feature:literal
        ),* $(,)?
    ) => {
        /// All public backend traits compiled into this build of `ouro-system`.
        pub const TRAITS: &[$crate::TraitInfo] = &[
            $(
                #[cfg($cfg_meta)]
                $crate::TraitInfo {
                    name: stringify!($name),
                    module: stringify!($module),
                    feature: $feature,
                },
            )*
        ];

        /// Invoke `$callback!(module::Trait => "feature", ...)` for every compiled-in backend trait.
        ///
        /// Evaluated against `ouro-system`'s own compiled Cargo features so downstream crates
        /// such as `ouro-test` see the exact set of traits compiled into `ouro-system`.
        ///
        /// ```
        /// macro_rules! count_traits {
        ///     ($($m:ident :: $t:ident => $f:literal),* $(,)?) => {
        ///         (&[$(stringify!($t)),*] as &[&str]).len()
        ///     };
        /// }
        /// assert_eq!(ouro_system::for_each_trait!(count_traits), ouro_system::TRAITS.len());
        /// ```
        #[macro_export]
        macro_rules! for_each_trait {
            ($callback:ident) => {
                $crate::__for_each_trait_acc!(
                    $callback;
                    [];
                    $( [ $gate : $module :: $name => $feature ] )*
                )
            };
        }
    };
}

/// Internal accumulator for [`for_each_trait!`].
#[doc(hidden)]
#[macro_export]
macro_rules! __for_each_trait_acc {
    (
        $callback:ident;
        [ $($acc:tt)* ];
    ) => {
        $callback!($($acc)*)
    };
    (
        $callback:ident;
        [ $($acc:tt)* ];
        [ $gate:ident : $module:ident :: $name:ident => $feature:literal ]
        $($rest:tt)*
    ) => {
        $crate::$gate!(
            $callback;
            [ $($acc)* ];
            [ $module :: $name => $feature ]
            $($rest)*
        )
    };
}
