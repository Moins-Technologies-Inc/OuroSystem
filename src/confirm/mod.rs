//! Opt-in confirmation contract for `ouro-system` (`CORE-012`, FD1-confirm, R19).
//!
//! Compiled only when feature `confirm` is enabled. Defines [`ConfirmedAction`], [`ActionTarget`]
//! with its normative [`ConfirmTarget`] and [`ClickTarget`] implementations, [`map_mint_error`],
//! [`check_confirmed_action`], and the sole public constructor of [`ConsoleCommand`].

pub(crate) mod system;

#[cfg(any(feature = "power", feature = "services", feature = "snapshots"))]
use ouro_privileged_client::ParamValue;
use ouro_privileged_client::confirm::{
    ClickTarget, ConfirmLimits, ConfirmTarget, Confirmed, MintError, Requirement,
};
use ouro_privileged_client::console::ConsoleLine;
use ouro_privileged_client::{ConfirmRule, PlanReply};

use crate::{ConfirmationReason, ConsoleCommand, SystemError};

/// Single-use, non-cloneable confirmation token bound to an [`ActionTarget`] (CORE-012 R19, F2).
///
/// Exists only when feature `confirm` is enabled (FD1-confirm).
pub type ConfirmedAction = Confirmed<ActionTarget>;

/// Action target authorised by a [`ConfirmedAction`] (CORE-012 "Shared API", N2, N3).
///
/// Each backend checks `confirmed.check(&expected, &limits)` against an [`ActionTarget`] rebuilt
/// from its own arguments before any acting call. Variants exist only when their backend Cargo
/// feature is enabled.
///
/// ```
/// # #[cfg(feature = "power")]
/// # {
/// use ouro_privileged_client::confirm::{ConfirmTarget, Requirement};
/// use ouro_system::ActionTarget;
/// use ouro_system::power::{PlanChoice, PowerPlan};
///
/// let target = ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Balanced));
/// assert_eq!(target.requirement(), Requirement::Click);
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActionTarget {
    /// systemd unit action (`CORE-012g`; includes `force` since round 5, N11).
    #[cfg(feature = "services")]
    Unit {
        /// Manager scope (`System` or `User`).
        scope: crate::services::Scope,
        /// Target systemd unit name.
        unit: crate::services::UnitName,
        /// Requested unit action.
        action: crate::services::UnitAction,
        /// Whether overriding `system.services.protected` was requested.
        force: crate::services::Force,
    },
    /// Printer queue administration action (`CORE-012i`).
    #[cfg(feature = "printers")]
    Printer {
        /// Target CUPS queue name.
        queue: crate::printers::QueueName,
        /// Administrative operation on `queue`.
        action: crate::printers::PrinterAdmin,
    },
    /// Adding a new printer queue (`CORE-012i`).
    #[cfg(feature = "printers")]
    AddPrinter {
        /// Desired CUPS queue name.
        queue: crate::printers::QueueName,
        /// SHA-256 digest of the validated device URI (never raw credentials).
        device_uri_digest: [u8; 32],
    },
    /// Active CUPS backend device discovery (`CORE-012i`).
    #[cfg(feature = "printers")]
    DiscoverWithCups,
    /// Cancelling another user's print job via `cups-pk-helper` (`CORE-012i`).
    #[cfg(feature = "printers")]
    CancelForeignJob(crate::printers::JobId),
    /// Privileged power-plan switch (`CORE-012e`).
    #[cfg(feature = "power")]
    PowerPlan(crate::power::PlanChoice),
    /// Creating a Snapper snapshot (`CORE-012j`).
    #[cfg(feature = "snapshots")]
    SnapshotCreate {
        /// Snapper configuration name.
        config: crate::snapshots::ConfigName,
    },
    /// Deleting Snapper snapshots on the direct path (`CORE-012j`).
    #[cfg(feature = "snapshots")]
    SnapshotDelete {
        /// Snapper configuration name.
        config: crate::snapshots::ConfigName,
        /// Snapshot numbers to delete.
        numbers: Vec<crate::snapshots::SnapshotNo>,
    },
}

/// Format the normative snapshot-deletion confirmation phrase
/// (`DELETE SNAPSHOTS <config> <numbers>`).
///
/// ```
/// use ouro_system::confirm::format_snapshot_delete_phrase;
/// use ouro_system::snapshots::{ConfigName, SnapshotNo};
///
/// let phrase = format_snapshot_delete_phrase(
///     &ConfigName::new("root"),
///     &[SnapshotNo(4), SnapshotNo(9)],
/// );
/// assert_eq!(phrase, "DELETE SNAPSHOTS root 4,9");
/// ```
#[cfg(feature = "snapshots")]
#[must_use]
pub fn format_snapshot_delete_phrase(
    config: &crate::snapshots::ConfigName,
    numbers: &[crate::snapshots::SnapshotNo],
) -> String {
    let mut joined = String::new();
    for (idx, n) in numbers.iter().enumerate() {
        if idx > 0 {
            joined.push(',');
        }
        joined.push_str(&n.0.to_string());
    }
    format!("DELETE SNAPSHOTS {} {joined}", config.as_str())
}

impl ConfirmTarget for ActionTarget {
    fn requirement(&self) -> Requirement {
        #[cfg(not(any(
            feature = "services",
            feature = "printers",
            feature = "power",
            feature = "snapshots",
        )))]
        {
            match *self {}
        }
        #[cfg(any(
            feature = "services",
            feature = "printers",
            feature = "power",
            feature = "snapshots",
        ))]
        match self {
            #[cfg(feature = "services")]
            Self::Unit {
                scope,
                unit,
                action,
                force,
            } => {
                use crate::services::{Force, Scope, UnitAction};
                match (scope, force, action) {
                    (
                        Scope::System | Scope::User,
                        Force::Protected,
                        UnitAction::Start
                        | UnitAction::Stop
                        | UnitAction::Restart
                        | UnitAction::TryRestart
                        | UnitAction::Enable
                        | UnitAction::Disable,
                    ) => Requirement::Phrase {
                        expected: format!("FORCE {}", unit.as_str()),
                        root_shell_ack: false,
                    },
                    (
                        Scope::System,
                        Force::None,
                        UnitAction::Start | UnitAction::Stop | UnitAction::Restart,
                    ) => Requirement::Click,
                    (Scope::System, Force::None, UnitAction::Enable) => Requirement::Phrase {
                        expected: format!("ENABLE {}", unit.as_str()),
                        root_shell_ack: false,
                    },
                    (Scope::System, Force::None, UnitAction::Disable) => Requirement::Phrase {
                        expected: format!("DISABLE {}", unit.as_str()),
                        root_shell_ack: false,
                    },
                    (Scope::System, Force::None, UnitAction::TryRestart) => Requirement::Phrase {
                        expected: format!("TRY-RESTART {}", unit.as_str()),
                        root_shell_ack: false,
                    },
                    (
                        Scope::User,
                        Force::None,
                        UnitAction::Start
                        | UnitAction::Stop
                        | UnitAction::Restart
                        | UnitAction::TryRestart
                        | UnitAction::Enable
                        | UnitAction::Disable,
                    ) => Requirement::Click,
                }
            }
            #[cfg(feature = "printers")]
            Self::Printer { queue, action } => match action {
                crate::printers::PrinterAdmin::Remove => Requirement::Phrase {
                    expected: format!("REMOVE PRINTER {}", queue.as_str()),
                    root_shell_ack: false,
                },
                crate::printers::PrinterAdmin::SetEnabled(_)
                | crate::printers::PrinterAdmin::SetAccepting(_)
                | crate::printers::PrinterAdmin::SetDefault => Requirement::Click,
            },
            #[cfg(feature = "printers")]
            Self::AddPrinter { .. } | Self::DiscoverWithCups | Self::CancelForeignJob(_) => {
                Requirement::Click
            }
            #[cfg(feature = "power")]
            Self::PowerPlan(_) => Requirement::Click,
            #[cfg(feature = "snapshots")]
            Self::SnapshotCreate { .. } => Requirement::Click,
            #[cfg(feature = "snapshots")]
            Self::SnapshotDelete { config, numbers } => Requirement::Phrase {
                expected: format_snapshot_delete_phrase(config, numbers),
                root_shell_ack: false,
            },
        }
    }
}

impl ClickTarget for ActionTarget {
    fn matches_plan(&self, plan: &PlanReply) -> bool {
        if plan.confirm() != &ConfirmRule::Click {
            return false;
        }
        #[cfg(not(any(
            feature = "services",
            feature = "printers",
            feature = "power",
            feature = "snapshots",
        )))]
        {
            match *self {}
        }
        #[cfg(any(
            feature = "services",
            feature = "printers",
            feature = "power",
            feature = "snapshots",
        ))]
        match self {
            #[cfg(feature = "power")]
            Self::PowerPlan(choice) => {
                let mode = power_plan_mode_str(*choice);
                plan.recipe() == "power-plan"
                    && plan.params().get("mode") == Some(&ParamValue::Str(mode.to_owned()))
            }
            #[cfg(feature = "snapshots")]
            Self::SnapshotCreate { config } => {
                plan.recipe() == "snapshots"
                    && plan.params().get("action") == Some(&ParamValue::Str("create".to_owned()))
                    && plan.params().get("config")
                        == Some(&ParamValue::Str(config.as_str().to_owned()))
            }
            #[cfg(feature = "services")]
            Self::Unit {
                scope,
                unit,
                action,
                force,
            } => {
                use crate::services::{Force, Scope, UnitAction};
                let verb = match (scope, force, action) {
                    (Scope::System, Force::None, UnitAction::Start) => "start",
                    (Scope::System, Force::None, UnitAction::Stop) => "stop",
                    (Scope::System, Force::None, UnitAction::Restart) => "restart",
                    (
                        Scope::System,
                        Force::None,
                        UnitAction::TryRestart | UnitAction::Enable | UnitAction::Disable,
                    )
                    | (
                        Scope::User,
                        Force::None | Force::Protected,
                        UnitAction::Start
                        | UnitAction::Stop
                        | UnitAction::Restart
                        | UnitAction::TryRestart
                        | UnitAction::Enable
                        | UnitAction::Disable,
                    )
                    | (
                        Scope::System,
                        Force::Protected,
                        UnitAction::Start
                        | UnitAction::Stop
                        | UnitAction::Restart
                        | UnitAction::TryRestart
                        | UnitAction::Enable
                        | UnitAction::Disable,
                    ) => return false,
                };
                plan.recipe() == "unit-control"
                    && plan.params().get("unit") == Some(&ParamValue::Str(unit.as_str().to_owned()))
                    && plan.params().get("verb") == Some(&ParamValue::Str(verb.to_owned()))
            }
            #[cfg(feature = "printers")]
            Self::Printer { .. }
            | Self::AddPrinter { .. }
            | Self::DiscoverWithCups
            | Self::CancelForeignJob(_) => false,
            #[cfg(feature = "snapshots")]
            Self::SnapshotDelete { .. } => false,
        }
    }
}

/// Map a CORE-009d [`MintError`] into [`SystemError::ConfirmationRequired`].
///
/// ```
/// use ouro_privileged_client::confirm::MintError;
/// use ouro_system::{ConfirmationReason, SystemError, map_mint_error};
///
/// let err = map_mint_error(MintError::StaleToken);
/// assert!(matches!(
///     err,
///     SystemError::ConfirmationRequired { reason: ConfirmationReason::Stale }
/// ));
/// ```
#[must_use]
pub fn map_mint_error(err: MintError) -> SystemError {
    let reason = match err {
        MintError::LimitsUntrusted => ConfirmationReason::LimitsUntrusted,
        MintError::TargetMismatch => ConfirmationReason::TargetMismatch,
        MintError::StaleToken | MintError::StaleGesture => ConfirmationReason::Stale,
        MintError::GestureTooWeak
        | MintError::PhraseMismatch
        | MintError::RootShellNotAcknowledged
        | MintError::NotClickEligible => ConfirmationReason::TooWeak,
        MintError::NotLocal(_) | MintError::NoTty => ConfirmationReason::Missing,
    };
    SystemError::ConfirmationRequired { reason }
}

/// Shared fail-closed token verification helper for `<Backend>Confirm` implementations.
///
/// Returns `LimitsUntrusted` whenever `limits` is `Err` (including a `System` built with
/// `System::open`), `Missing` when `confirmed` is `None`, or the mapped `MintError` if
/// `confirmed.check(expected, limits)` fails.
///
/// ```
/// # #[cfg(feature = "power")]
/// # {
/// use ouro_privileged_client::confirm::MintError;
/// use ouro_system::confirm::check_confirmed_action;
/// use ouro_system::power::{PlanChoice, PowerPlan};
/// use ouro_system::{ActionTarget, ConfirmationReason, SystemError};
///
/// let target = ActionTarget::PowerPlan(PlanChoice::Plan(PowerPlan::Balanced));
/// let err = check_confirmed_action(Err(MintError::LimitsUntrusted), None, &target).unwrap_err();
/// assert!(matches!(
///     err,
///     SystemError::ConfirmationRequired { reason: ConfirmationReason::LimitsUntrusted }
/// ));
/// # }
/// ```
pub fn check_confirmed_action(
    limits: Result<&ConfirmLimits, MintError>,
    confirmed: Option<&ConfirmedAction>,
    expected: &ActionTarget,
) -> Result<(), SystemError> {
    let limits = match limits {
        Ok(limits) => limits,
        Err(err) => {
            tracing::warn!(
                target: "ouro_system",
                mint_error = ?err,
                "confirmation limits untrusted; refusing token-taking mutation"
            );
            return Err(SystemError::ConfirmationRequired {
                reason: ConfirmationReason::LimitsUntrusted,
            });
        }
    };
    let Some(token) = confirmed else {
        return Err(SystemError::ConfirmationRequired {
            reason: ConfirmationReason::Missing,
        });
    };
    token.check(expected, limits).map_err(map_mint_error)
}

impl ConsoleCommand {
    /// Construct a [`ConsoleCommand`] from a CORE-009g validated [`ConsoleLine`].
    ///
    /// This is the sole public constructor of [`ConsoleCommand`] and exists only with
    /// feature `confirm` (FD1-confirm rule 3).
    ///
    /// ```
    /// use ouro_privileged_client::console::{ConsoleProgram, ConsoleToken, console_command};
    /// use ouro_system::ConsoleCommand;
    ///
    /// let line = console_command(
    ///     ConsoleProgram::Tlp,
    ///     &[ConsoleToken::tlp_mode("balanced").unwrap()],
    /// )
    /// .unwrap();
    /// let cmd = ConsoleCommand::from_console_line(line);
    /// assert_eq!(cmd.as_str(), "/usr/bin/tlp balanced");
    /// ```
    #[must_use]
    pub fn from_console_line(line: ConsoleLine) -> Self {
        Self::from_verified_line(line.as_str().into())
    }
}

impl From<ConsoleLine> for ConsoleCommand {
    fn from(line: ConsoleLine) -> Self {
        Self::from_console_line(line)
    }
}

#[cfg(feature = "power")]
const fn power_plan_mode_str(choice: crate::power::PlanChoice) -> &'static str {
    use crate::power::{PlanChoice, PowerPlan};
    match choice {
        PlanChoice::Plan(PowerPlan::Performance) => "performance",
        PlanChoice::Plan(PowerPlan::Balanced) => "balanced",
        PlanChoice::Plan(PowerPlan::PowerSaver) => "power-saver",
        PlanChoice::Automatic => "automatic",
    }
}

/// Compose the console `/usr/bin/tlp <mode>` command for the `Risky` legacy `helper` setter
/// (`CORE-012e` round 7/8).
#[cfg(feature = "power")]
#[must_use]
pub(crate) fn tlp_console_command(choice: crate::power::PlanChoice) -> Option<ConsoleCommand> {
    use crate::power::{PlanChoice, PowerPlan};
    use ouro_privileged_client::console::{ConsoleProgram, ConsoleToken, console_command};

    let mode = match choice {
        PlanChoice::Plan(PowerPlan::Performance) => "performance",
        PlanChoice::Plan(PowerPlan::Balanced) => "balanced",
        PlanChoice::Plan(PowerPlan::PowerSaver) => "power-saver",
        PlanChoice::Automatic => "start",
    };
    let tok = ConsoleToken::tlp_mode(mode)?;
    console_command(ConsoleProgram::Tlp, &[tok]).map(ConsoleCommand::from_console_line)
}
