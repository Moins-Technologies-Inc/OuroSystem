//! Services backend base traits, plain data types, and systemd D-Bus implementation
//! (`CORE-012g` Slice 1, read-only + user-scope, zero `ouro-privileged-client` dependency).

pub mod backend;
pub mod clients;
pub mod model;
pub mod validate;
pub mod watchers;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

pub use backend::ServicesBackend;
pub use clients::{
    RawLinkChange, RawListedUnit, RawUnitFile, SYSTEMD_DEST, SYSTEMD_MANAGER_IFACE,
    SYSTEMD_MANAGER_PATH, SYSTEMD_UNIT_IFACE, SYSTEMD_UNIT_PATH_PREFIX, SystemdManagerClient,
    SystemdUnitClient,
};
pub use model::parse_unit_detail_props;
pub use validate::{
    ALL_UNIT_TYPES, MAX_UNIT_NAME_BYTES, UnitRefusal, check_action_refusal,
    escape_unit_object_path, is_protected_refusal, matches_protected_glob,
    unescape_unit_object_path, validate_action_unit_name, validate_unit_name,
};
pub use watchers::ServicesDomainGuard;

use crate::SystemError;
use crate::services::backend::JobWatchInner;

/// systemd manager scope (system bus vs user session bus).
///
/// ```
/// use ouro_system::services::Scope;
///
/// assert_ne!(Scope::System, Scope::User);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// System-wide systemd manager (`PID 1` on the system bus).
    System,
    /// Current user's systemd manager (`systemd --user` on the session bus).
    User,
}

/// Tokenless user-scope unit action accepted by [`Services::act_user`] (`CORE-012g` rev 17/18).
///
/// Carries no `Scope` and no `Force` so it can never express a system-scope or forced action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserUnitAction {
    /// Start the unit (`StartUnit`).
    Start,
    /// Stop the unit (`StopUnit`).
    Stop,
    /// Restart the unit (`RestartUnit`, starts if stopped).
    Restart,
    /// Restart the unit only if already active (`TryRestartUnit`).
    TryRestart,
    /// Enable the unit file (`EnableUnitFilesWithFlags`).
    Enable,
    /// Disable the unit file (`DisableUnitFilesWithFlags`).
    Disable,
}

/// Unit action enumeration used across services types and confirmation targets (`CORE-012g` rev 18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitAction {
    /// Start the unit.
    Start,
    /// Stop the unit.
    Stop,
    /// Restart the unit.
    Restart,
    /// Try-restart the unit (never starts a stopped unit).
    TryRestart,
    /// Enable the unit file.
    Enable,
    /// Disable the unit file.
    Disable,
}

/// Whether an action attempts to override `system.services.protected` (`CORE-012g` rev 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Force {
    /// Standard unforced action (protected units are refused).
    None,
    /// Explicit override for a protected unit (requires `FORCE <unit>` token under `confirm`).
    Protected,
}

/// Validated systemd unit name for actions (listing accepts escaped names read-only).
///
/// ```
/// use ouro_system::services::UnitName;
///
/// let name = UnitName::new("pipewire.service");
/// assert_eq!(name.as_str(), "pipewire.service");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnitName(Box<str>);

impl UnitName {
    /// Construct a unit name wrapper.
    #[must_use]
    pub fn new(name: impl Into<Box<str>>) -> Self {
        Self(name.into())
    }

    /// Borrow the unit name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Opaque systemd D-Bus job object path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JobPath(Box<str>);

impl JobPath {
    /// Construct a job object path wrapper.
    #[must_use]
    pub fn new(path: impl Into<Box<str>>) -> Self {
        Self(path.into())
    }

    /// Borrow the job object path string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// systemd unit type filter entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitType {
    /// `.service`
    Service,
    /// `.socket`
    Socket,
    /// `.timer`
    Timer,
    /// `.target`
    Target,
    /// `.path`
    Path,
    /// `.mount`
    Mount,
    /// `.scope`
    Scope,
    /// `.slice`
    Slice,
}

/// Active-state filter for [`UnitFilter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActiveStateFilter {
    /// Active units.
    Active,
    /// Inactive units.
    Inactive,
    /// Failed units.
    Failed,
    /// Activating units.
    Activating,
    /// Deactivating units.
    Deactivating,
}

/// Filter passed to [`Services::list`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitFilter {
    /// Allowed unit types (empty means config default `system.services.unit_types`).
    pub types: Vec<UnitType>,
    /// Allowed active states (empty means all states).
    pub states: Vec<ActiveStateFilter>,
    /// Optional glob pattern.
    pub pattern: Option<String>,
}

/// systemd unit load state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    /// Loaded.
    Loaded,
    /// Not found.
    NotFound,
    /// Masked.
    Masked,
    /// Error loading unit file.
    Error,
    /// Stub unit.
    Stub,
    /// Unrecognised future load state preserved raw.
    Other(Box<str>),
}

/// systemd unit active state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveState {
    /// Active.
    Active,
    /// Reloading.
    Reloading,
    /// Inactive.
    Inactive,
    /// Failed.
    Failed,
    /// Activating.
    Activating,
    /// Deactivating.
    Deactivating,
    /// Maintenance.
    Maintenance,
    /// Refreshing.
    Refreshing,
    /// Unrecognised future active state preserved raw.
    Other(Box<str>),
}

/// systemd unit file enablement state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Enablement {
    /// Enabled.
    Enabled,
    /// Enabled for this boot only.
    EnabledRuntime,
    /// Disabled.
    Disabled,
    /// Static (cannot be enabled/disabled).
    Static,
    /// Indirect.
    Indirect,
    /// Masked.
    Masked,
    /// Masked for this boot only.
    MaskedRuntime,
    /// Generated dynamically.
    Generated,
    /// Transient runtime unit.
    Transient,
    /// Alias.
    Alias,
    /// Unrecognised future enablement state preserved raw.
    Other(Box<str>),
}

/// Pending systemd job type on a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobKind {
    /// Start job.
    Start,
    /// Stop job.
    Stop,
    /// Restart job.
    Restart,
    /// Reload job.
    Reload,
    /// Other job type.
    Other(Box<str>),
}

/// Summary row for one systemd unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitSummary {
    /// Unit name (including escaped names read-only).
    pub name: Box<str>,
    /// Sanitised unit description.
    pub description: String,
    /// Load state.
    pub load: LoadState,
    /// Active state.
    pub active: ActiveState,
    /// Raw sub-state string (preserved verbatim as OuroManagement does).
    pub sub: Box<str>,
    /// Unit file enablement state, if known.
    pub enablement: Option<Enablement>,
    /// Queued job kind, if any.
    pub job: Option<JobKind>,
}

/// Detailed read-only view of one systemd unit (`org.freedesktop.systemd1.Unit` allow-list only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitDetail {
    /// Core summary fields.
    pub summary: UnitSummary,
    /// Fragment path on disk, if any.
    pub fragment_path: Option<PathBuf>,
    /// Timestamp when the unit entered `active`, if known.
    pub active_enter: Option<SystemTime>,
    /// Restart counter, if available.
    pub n_restarts: Option<u32>,
    /// Whether `CanStart` is true.
    pub can_start: bool,
    /// Whether `CanStop` is true.
    pub can_stop: bool,
}

/// Symlink change reported by `EnableUnitFilesWithFlags` / `DisableUnitFilesWithFlags`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkChange {
    /// Change kind (`symlink` or `unlink`).
    pub kind: Box<str>,
    /// Link path.
    pub path: PathBuf,
    /// Symlink destination, if applicable.
    pub destination: Option<PathBuf>,
}

/// Terminal result of a systemd job from `JobRemoved`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobResult {
    /// Job was cancelled or superseded.
    Canceled,
    /// Job timed out.
    Timeout,
    /// Job failed.
    Failed,
    /// Dependency failed.
    Dependency,
    /// Job was skipped.
    Skipped,
    /// Any other result string preserved raw.
    Other(Box<str>),
}

/// Opaque handle owning a pre-installed `JobRemoved` subscription and completion buffer.
pub struct JobWatch {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
    inner: Option<Arc<Mutex<JobWatchInner>>>,
}

impl JobWatch {
    /// Construct a job-watch handle with a cleanup callback invoked on drop.
    #[must_use]
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
            inner: None,
        }
    }

    pub(crate) fn from_inner(inner: JobWatchInner) -> Self {
        Self {
            on_drop: None,
            inner: Some(Arc::new(Mutex::new(inner))),
        }
    }

    pub(crate) fn wait_for(
        &self,
        expected_job_path: &str,
        timeout: Duration,
    ) -> Result<String, SystemError> {
        let Some(inner) = self.inner.as_ref() else {
            return Err(SystemError::Unsupported { what: "services" });
        };
        let mut guard = inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.wait_for(expected_job_path, timeout)
    }
}

impl std::fmt::Debug for JobWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobWatch").finish_non_exhaustive()
    }
}

impl Drop for JobWatch {
    fn drop(&mut self) {
        self.inner.take();
        if let Some(cb) = self.on_drop.take() {
            cb();
        }
    }
}

/// Outcome of a privileged `unit-control` helper job (plain `ouro-system` type, B17-N2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HelperOutcome {
    /// Helper applied the unit action successfully.
    Applied,
    /// systemd reported a post-action job failure (for example `start-limit-hit`).
    PostActionFailed,
    /// Any other bounded outcome name reported by the helper.
    Other(Box<str>),
}

/// Plain `ouro-system` summary of a finished privileged `unit-control` helper job (B17-N2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperFinished {
    /// Helper transaction identifier.
    pub tx_id: Box<str>,
    /// Helper outcome category.
    pub outcome: HelperOutcome,
    /// Underlying systemd job result, when reported.
    pub job_result: Option<JobResult>,
}

/// Handle returned by [`Services::act_user`] (and `ServicesConfirm::act`) for [`Services::wait`].
///
/// `Helper` exists in every build (constructed only with feature `privileged`) and names no
/// `ouro-privileged-client` type (CORE-012 FD1-confirm rule 3, B17-N2).
#[derive(Debug)]
#[non_exhaustive]
pub enum ActionStarted {
    /// A systemd manager job with a pre-installed `JobRemoved` subscription.
    Job {
        /// systemd job object path.
        job: JobPath,
        /// Target unit name.
        unit: Box<str>,
        /// Pre-installed `JobRemoved` subscription and buffer.
        watch: JobWatch,
    },
    /// Enablement or disablement completed synchronously.
    Enablement {
        /// Link changes performed by systemd.
        changes: Vec<LinkChange>,
    },
    /// System-scope `unit-control` job completed by the CORE-009 privileged helper.
    Helper {
        /// Helper job identifier.
        job_id: Box<str>,
        /// Target unit name.
        unit: Box<str>,
        /// Final helper result mapped into plain `ouro-system` data.
        finished: HelperFinished,
    },
}

/// Final outcome returned by [`Services::wait`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActionOutcome {
    /// Unit job succeeded; carries the post-action unit state.
    Done {
        /// Unit active state after completion.
        active: ActiveState,
        /// Unit sub-state after completion.
        sub: Box<str>,
    },
    /// Unit job failed with a terminal [`JobResult`].
    Failed(JobResult),
    /// Enablement change finished with the resulting [`Enablement`].
    Enablement(Enablement),
}

/// RAII guard for a narrow per-unit watch (`Services::watch`).
pub struct WatchGuard {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl WatchGuard {
    /// Construct a watch guard with a cleanup callback invoked on drop.
    #[must_use]
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }
}

impl std::fmt::Debug for WatchGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchGuard").finish_non_exhaustive()
    }
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        if let Some(cb) = self.on_drop.take() {
            cb();
        }
    }
}

/// Change events emitted by the services backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServicesEvent {
    /// One watched unit changed active state.
    UnitChanged {
        /// Manager scope.
        scope: Scope,
        /// Unit name.
        name: Box<str>,
        /// New active state.
        active: ActiveState,
    },
    /// Unit inventory changed for a scope.
    UnitsChanged(Scope),
    /// A tracked systemd job finished.
    JobRemoved {
        /// Manager scope.
        scope: Scope,
        /// Job object path.
        job: JobPath,
        /// Terminal job result.
        result: JobResult,
    },
}

/// Synchronous, event-driven systemd services backend trait (`CORE-012g`).
pub trait Services: Send + Sync {
    /// List systemd units in `scope` matching `filter`.
    fn list(&self, scope: Scope, filter: &UnitFilter) -> Result<Vec<UnitSummary>, SystemError>;
    /// Read detailed allow-listed metadata for one unit.
    fn unit(&self, scope: Scope, name: &UnitName) -> Result<UnitDetail, SystemError>;
    /// Check whether a unit is currently active.
    fn is_active(&self, scope: Scope, name: &UnitName) -> Result<bool, SystemError>;
    /// Tokenless user-scope unit action (no `Scope`, no `Force`; protected units refused).
    fn act_user(
        &self,
        name: &UnitName,
        action: UserUnitAction,
    ) -> Result<ActionStarted, SystemError>;
    /// Wait for a started action to complete (or map an already-finished `Helper` result).
    fn wait(
        &self,
        started: &ActionStarted,
        timeout: Duration,
    ) -> Result<ActionOutcome, SystemError>;
    /// Install per-unit match rules for a small set of units; removed on drop.
    fn watch(&self, scope: Scope, names: &[UnitName]) -> Result<WatchGuard, SystemError>;
}

/// Confirmation-aware systemd services extension trait (`CORE-012g`, feature `confirm`).
#[cfg(feature = "confirm")]
pub trait ServicesConfirm: Services {
    /// Perform a system-scope or forced (`Force::Protected`) unit action (`CORE-012g`, R19).
    ///
    /// Requires a valid [`crate::ConfirmedAction`] for `ActionTarget::Unit { scope, unit, action, force }`
    /// whenever `scope == Scope::System` or `force == Force::Protected`. Risky system-scope
    /// actions return `SeparatePathRequired` with the validated `systemctl` console command.
    fn act(
        &self,
        scope: Scope,
        name: &UnitName,
        action: UnitAction,
        force: Force,
        confirmed: Option<crate::ConfirmedAction>,
    ) -> Result<ActionStarted, SystemError>;
}
