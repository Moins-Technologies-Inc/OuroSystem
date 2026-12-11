//! Printers backend base traits and plain data types (`CORE-012i`, CUPS IPP + Avahi).

use std::time::SystemTime;

use crate::{Permission, SystemError};

/// Validated CUPS printer queue name (printable, no `/`, `#`, space; max 127 bytes).
///
/// ```
/// use ouro_system::printers::QueueName;
///
/// let queue = QueueName::new("HP_Smart_Tank");
/// assert_eq!(queue.as_str(), "HP_Smart_Tank");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QueueName(Box<str>);

impl QueueName {
    /// Construct a printer queue name wrapper.
    #[must_use]
    pub fn new(name: impl Into<Box<str>>) -> Self {
        Self(name.into())
    }

    /// Borrow the queue name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// CUPS numeric job identifier.
///
/// ```
/// use ouro_system::printers::JobId;
///
/// assert_ne!(JobId(1), JobId(2));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(pub i32);

/// Validated printer device URI with any `user:password@` userinfo rejected/stripped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceUri(Box<str>);

impl DeviceUri {
    /// Construct a device URI wrapper.
    #[must_use]
    pub fn new(uri: impl Into<Box<str>>) -> Self {
        Self(uri.into())
    }

    /// Borrow the URI string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Filter for `Printers::jobs` (`Get-Jobs` `which-jobs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhichJobs {
    /// Active and pending jobs.
    NotCompleted,
    /// Completed jobs.
    Completed,
    /// Both active and completed jobs.
    All,
}

/// IPP printer state (`printer-state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrinterState {
    /// Idle and ready.
    Idle,
    /// Currently printing.
    Processing,
    /// Stopped / paused.
    Stopped,
}

/// Severity of an IPP `printer-state-reasons` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonSeverity {
    /// Informational report (`-report`).
    Report,
    /// Warning (`-warning`).
    Warning,
    /// Error (`-error`).
    Error,
}

/// Parsed IPP `printer-state-reasons` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateReason {
    /// Reason keyword without the severity suffix.
    pub code: Box<str>,
    /// Severity suffix.
    pub severity: ReasonSeverity,
}

/// Supply marker (ink/toner) level reported by CUPS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// Sanitised supply name.
    pub name: String,
    /// Supply type (for example `ink-cartridge`, `toner`).
    pub kind: Box<str>,
    /// Optional hex colour string (for example `#00FFFF`).
    pub colour: Option<Box<str>>,
    /// Level percentage (`0..=100`), or `None` when unknown/unavailable (`-1`/`-2`/`-3`).
    pub level: Option<u8>,
}

/// Summary of one CUPS printer queue or temporary driverless destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printer {
    /// Queue name.
    pub queue: QueueName,
    /// Sanitised printer info/description.
    pub info: String,
    /// Optional location string.
    pub location: Option<String>,
    /// Optional make and model string.
    pub make_model: Option<String>,
    /// Current printer state.
    pub state: PrinterState,
    /// Active state reasons.
    pub reasons: Vec<StateReason>,
    /// Whether the queue is accepting new jobs.
    pub accepting: bool,
    /// Whether the queue is shared on the network.
    pub shared: bool,
    /// Whether this is a discovered driverless temporary destination.
    pub temporary: bool,
    /// Ink/toner marker levels.
    pub markers: Vec<Marker>,
    /// Number of queued jobs.
    pub queued_jobs: u32,
}

/// Full snapshot of printers and CUPS scheduler state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintersState {
    /// Known printer queues and temporary destinations.
    pub printers: Vec<Printer>,
    /// Default destination queue, if set.
    pub default: Option<QueueName>,
    /// Whether the CUPS scheduler is reachable.
    pub scheduler_running: bool,
    /// Effective admin permission from `cups-pk-helper` presence and polkit default.
    pub admin: Permission,
}

/// IPP job state (`job-state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    /// Queued and pending.
    Pending,
    /// Held by user or system.
    PendingHeld,
    /// Currently printing.
    Processing,
    /// Processing stopped.
    ProcessingStopped,
    /// Cancelled.
    Canceled,
    /// Aborted due to error.
    Aborted,
    /// Completed successfully.
    Completed,
}

/// Summary of a CUPS print job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// Numeric job identifier.
    pub id: JobId,
    /// Target queue name.
    pub queue: QueueName,
    /// Whether `job-originating-user-name` matches our own login byte-for-byte.
    pub owner_is_self: bool,
    /// Salted hash of the document title (never logged plain).
    pub title_hash: u64,
    /// Sanitised document title for UI display.
    pub title: String,
    /// Current job state.
    pub state: JobState,
    /// Raw IPP job state reasons.
    pub reasons: Vec<Box<str>>,
    /// Completed pages count, if reported.
    pub pages_done: Option<u32>,
    /// Job creation timestamp, if reported.
    pub created: Option<SystemTime>,
}

/// Printer discovered via Avahi DNS-SD or CUPS discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPrinter {
    /// Sanitised display name.
    pub name: String,
    /// Validated device URI (no userinfo).
    pub device_uri: DeviceUri,
    /// Optional make and model.
    pub make_model: Option<String>,
    /// Optional location.
    pub location: Option<String>,
}

/// Printer driver model specification for adding a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Model {
    /// Driverless IPP Everywhere.
    Everywhere,
    /// Explicit PPD identifier.
    Ppd(String),
}

/// Request payload for adding a new printer queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddPrinter {
    /// Desired queue name.
    pub queue: QueueName,
    /// Validated device URI (userinfo rejected).
    pub device_uri: DeviceUri,
    /// Driver model.
    pub model: Model,
    /// Optional description.
    pub info: Option<String>,
    /// Optional location.
    pub location: Option<String>,
}

/// Change events emitted by the printers backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrintersEvent {
    /// Printer list changed.
    PrintersChanged,
    /// One printer changed state.
    PrinterState {
        /// Target queue name.
        queue: QueueName,
        /// New printer state.
        state: PrinterState,
    },
    /// Job list changed for a queue.
    JobsChanged {
        /// Target queue name.
        queue: QueueName,
    },
    /// One job changed state.
    Job {
        /// Job identifier.
        id: JobId,
        /// New job state.
        state: JobState,
    },
    /// Default printer changed.
    DefaultChanged,
    /// Discovered printers list changed.
    Discovered,
}

/// Synchronous, event-driven CUPS/Avahi printers backend trait (`CORE-012i`).
pub trait Printers: Send + Sync {
    /// Return a fresh, bounded snapshot of printers and scheduler state.
    fn snapshot(&self) -> Result<PrintersState, SystemError>;
    /// List CUPS jobs (`Get-Jobs`).
    fn jobs(&self, which: WhichJobs, mine_only: bool) -> Result<Vec<Job>, SystemError>;
    /// Cancel an own print job via IPP (foreign or unreadable owner returns `ConfirmationRequired { Missing }`).
    fn cancel_own_job(&self, job: JobId) -> Result<(), SystemError>;
    /// Hold an own print job via IPP (foreign or unreadable owner returns `Unsupported`).
    fn hold_job(&self, job: JobId) -> Result<(), SystemError>;
    /// Release an own held print job via IPP (foreign or unreadable owner returns `Unsupported`).
    fn release_job(&self, job: JobId) -> Result<(), SystemError>;
    /// Discover network printers via Avahi (fast, unprivileged).
    fn discover(&self) -> Result<Vec<DiscoveredPrinter>, SystemError>;
}

/// Administrative printer queue operation used in `ActionTarget::Printer` (`CORE-012i`).
///
/// ```
/// use ouro_system::printers::PrinterAdmin;
///
/// assert_ne!(PrinterAdmin::SetDefault, PrinterAdmin::Remove);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrinterAdmin {
    /// Pause (`false`) or resume (`true`) a queue.
    SetEnabled(bool),
    /// Reject (`false`) or accept (`true`) new jobs on a queue.
    SetAccepting(bool),
    /// Set the queue as the system default destination.
    SetDefault,
    /// Remove the queue permanently.
    Remove,
}

/// Confirmation-aware CUPS printers extension trait (`CORE-012i`, feature `confirm`).
#[cfg(feature = "confirm")]
pub trait PrintersConfirm: Printers {
    /// Cancel a print job (own job via IPP without token; foreign job requires a matching
    /// `ActionTarget::CancelForeignJob` token after the job-owner check).
    fn cancel_job(
        &self,
        job: JobId,
        confirmed: Option<crate::ConfirmedAction>,
    ) -> Result<(), SystemError>;
    /// Pause or resume a queue (`Risky` under round 8: returns `SeparatePathRequired`).
    fn set_enabled(
        &self,
        p: &QueueName,
        on: bool,
        confirmed: crate::ConfirmedAction,
    ) -> Result<(), SystemError>;
    /// Accept or reject jobs on a queue (`Risky` under round 8: returns `SeparatePathRequired`).
    fn set_accepting(
        &self,
        p: &QueueName,
        on: bool,
        confirmed: crate::ConfirmedAction,
    ) -> Result<(), SystemError>;
    /// Set the default printer queue (`Risky` under round 8: returns `SeparatePathRequired`).
    fn set_default(
        &self,
        p: &QueueName,
        confirmed: crate::ConfirmedAction,
    ) -> Result<(), SystemError>;
    /// Run active CUPS backend discovery (`ActionTarget::DiscoverWithCups`).
    fn discover_with_cups(
        &self,
        confirmed: crate::ConfirmedAction,
    ) -> Result<Vec<DiscoveredPrinter>, SystemError>;
    /// Add a new printer queue (`Risky`: returns `SeparatePathRequired { command: None }`).
    fn add(
        &self,
        req: &AddPrinter,
        confirmed: crate::ConfirmedAction,
    ) -> Result<QueueName, SystemError>;
    /// Remove a printer queue (`Risky`: returns `SeparatePathRequired` with `lpadmin -x`).
    fn remove(&self, p: &QueueName, confirmed: crate::ConfirmedAction) -> Result<(), SystemError>;
}
