//! Criterion 19 (b) `compile_fail` doctests (without `confirm`) and positive twins (with `confirm`).
//!
//! ## `ConfirmedAction`
//!
//! ```compile_fail
//! # #[cfg(not(feature = "confirm"))]
//! # {
//! use ouro_system::ConfirmedAction;
//! fn _f(_t: ConfirmedAction) {}
//! # }
//! # #[cfg(feature = "confirm")]
//! # compile_error!("compile_fail applies without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(feature = "confirm")]
//! # {
//! use ouro_system::ConfirmedAction;
//! fn _f(_t: ConfirmedAction) {}
//! # }
//! ```
//!
//! ## `ActionTarget`
//!
//! ```compile_fail
//! # #[cfg(not(feature = "confirm"))]
//! # {
//! use ouro_system::ActionTarget;
//! fn _f(_t: ActionTarget) {}
//! # }
//! # #[cfg(feature = "confirm")]
//! # compile_error!("compile_fail applies without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(feature = "confirm")]
//! # {
//! use ouro_system::ActionTarget;
//! fn _f(_t: ActionTarget) {}
//! # }
//! ```
//!
//! ## `System::open_with_confirm`
//!
//! ```compile_fail
//! # #[cfg(not(feature = "confirm"))]
//! # {
//! let _ = ouro_system::System::open_with_confirm;
//! # }
//! # #[cfg(feature = "confirm")]
//! # compile_error!("compile_fail applies without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(feature = "confirm")]
//! # {
//! let _ = ouro_system::System::open_with_confirm;
//! # }
//! ```
//!
//! ## `ConsoleCommand::from_console_line`
//!
//! ```compile_fail
//! # #[cfg(not(feature = "confirm"))]
//! # {
//! let _ = ouro_system::ConsoleCommand::from_console_line;
//! # }
//! # #[cfg(feature = "confirm")]
//! # compile_error!("compile_fail applies without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(feature = "confirm")]
//! # {
//! let _ = ouro_system::ConsoleCommand::from_console_line;
//! # }
//! ```
//!
//! ## `NetworkConfirm`
//!
//! ```compile_fail
//! # #[cfg(all(feature = "network", not(feature = "confirm")))]
//! # {
//! use ouro_system::network::NetworkConfirm;
//! fn _f(_t: &dyn NetworkConfirm) {}
//! # }
//! # #[cfg(not(all(feature = "network", not(feature = "confirm"))))]
//! # compile_error!("compile_fail applies with network and without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(all(feature = "network", feature = "confirm"))]
//! # {
//! use ouro_system::network::NetworkConfirm;
//! fn _f(_t: &dyn NetworkConfirm) {}
//! # }
//! ```
//!
//! ## `PowerConfirm`
//!
//! ```compile_fail
//! # #[cfg(all(feature = "power", not(feature = "confirm")))]
//! # {
//! use ouro_system::power::PowerConfirm;
//! fn _f(_t: &dyn PowerConfirm) {}
//! # }
//! # #[cfg(not(all(feature = "power", not(feature = "confirm"))))]
//! # compile_error!("compile_fail applies with power and without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(all(feature = "power", feature = "confirm"))]
//! # {
//! use ouro_system::power::PowerConfirm;
//! fn _f(_t: &dyn PowerConfirm) {}
//! # }
//! ```
//!
//! ## `ServicesConfirm`
//!
//! ```compile_fail
//! # #[cfg(all(feature = "services", not(feature = "confirm")))]
//! # {
//! use ouro_system::services::ServicesConfirm;
//! fn _f(_t: &dyn ServicesConfirm) {}
//! # }
//! # #[cfg(not(all(feature = "services", not(feature = "confirm"))))]
//! # compile_error!("compile_fail applies with services and without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(all(feature = "services", feature = "confirm"))]
//! # {
//! use ouro_system::services::ServicesConfirm;
//! fn _f(_t: &dyn ServicesConfirm) {}
//! # }
//! ```
//!
//! ## `PrintersConfirm`
//!
//! ```compile_fail
//! # #[cfg(all(feature = "printers", not(feature = "confirm")))]
//! # {
//! use ouro_system::printers::PrintersConfirm;
//! fn _f(_t: &dyn PrintersConfirm) {}
//! # }
//! # #[cfg(not(all(feature = "printers", not(feature = "confirm"))))]
//! # compile_error!("compile_fail applies with printers and without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(all(feature = "printers", feature = "confirm"))]
//! # {
//! use ouro_system::printers::PrintersConfirm;
//! fn _f(_t: &dyn PrintersConfirm) {}
//! # }
//! ```
//!
//! ## `SnapshotsConfirm`
//!
//! ```compile_fail
//! # #[cfg(all(feature = "snapshots", not(feature = "confirm")))]
//! # {
//! use ouro_system::snapshots::SnapshotsConfirm;
//! fn _f(_t: &dyn SnapshotsConfirm) {}
//! # }
//! # #[cfg(not(all(feature = "snapshots", not(feature = "confirm"))))]
//! # compile_error!("compile_fail applies with snapshots and without confirm");
//! ```
//!
//! ```no_run
//! # #[cfg(all(feature = "snapshots", feature = "confirm"))]
//! # {
//! use ouro_system::snapshots::SnapshotsConfirm;
//! fn _f(_t: &dyn SnapshotsConfirm) {}
//! # }
//! ```
